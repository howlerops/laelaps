//! The hub side of `sm ui` (client-api.md §5.17): push, pull, check and reset of the person's UI
//! profile. The HTTP calls are behind [`ProfileApi`] so the logic (If-Match, 412, 422 back to
//! files) is tested against a fake; [`HttpApi`] is the real one.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::check;
use super::files::{self, Bundle, State};

/// One hub answer: status, `ETag` (without quotes) and JSON body (`Null` when none).
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Value,
}

/// The UI profile routes for one signed-in person.
pub trait ProfileApi {
    fn hub(&self) -> &str;
    fn get(&self) -> impl Future<Output = Result<Reply>>;
    fn put(&self, profile: &Value, if_match: Option<&str>) -> impl Future<Output = Result<Reply>>;
    fn delete(&self) -> impl Future<Output = Result<Reply>>;
    fn check(&self, profile: &Value) -> impl Future<Output = Result<Reply>>;
}

/// [`ProfileApi`] over HTTPS with the person's session. The token only goes into the
/// `Authorization` header.
pub struct HttpApi {
    hub: String,
    token: String,
    client: reqwest::Client,
}

impl HttpApi {
    pub fn new(hub: &str, token: &str) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| anyhow!("the HTTP client could not start"))?;
        Ok(Self {
            hub: hub.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
            client,
        })
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Reply> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| anyhow!("{} could not be reached", self.hub))?;
        let status = response.status().as_u16();
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim_start_matches("W/").trim_matches('"').to_owned());
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        Ok(Reply { status, etag, body })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.hub)
    }
}

impl ProfileApi for HttpApi {
    fn hub(&self) -> &str {
        &self.hub
    }

    async fn get(&self) -> Result<Reply> {
        self.send(self.client.get(self.url("/v1/ui/profile"))).await
    }

    async fn put(&self, profile: &Value, if_match: Option<&str>) -> Result<Reply> {
        let mut request = self.client.put(self.url("/v1/ui/profile")).json(profile);
        if let Some(etag) = if_match {
            request = request.header(reqwest::header::IF_MATCH, format!("\"{etag}\""));
        }
        self.send(request).await
    }

    async fn delete(&self) -> Result<Reply> {
        self.send(self.client.delete(self.url("/v1/ui/profile")))
            .await
    }

    async fn check(&self, profile: &Value) -> Result<Reply> {
        self.send(
            self.client
                .post(self.url("/v1/ui/profile/check"))
                .json(profile),
        )
        .await
    }
}

/// The sentence for an answer none of the callers expected.
fn unexpected(hub: &str, reply: &Reply) -> anyhow::Error {
    match reply.status {
        401 => {
            anyhow!("{hub} did not accept your session (expired or signed out): run `sm ui login`")
        }
        429 => anyhow!("{hub} is rate limiting UI profile changes: try again in a minute"),
        status => {
            let message = reply.body["message"].as_str().unwrap_or("no details");
            anyhow!("{hub} answered HTTP {status}: {message}")
        }
    }
}

/// Prints the problems (one `file: /pointer: message` per line) and fails.
fn fail_with<T>(out: &mut impl Write, problems: &[files::FileProblem], what: &str) -> Result<T> {
    for problem in problems {
        writeln!(out, "{problem}")?;
    }
    bail!(
        "{what}: {} problem{} (fix each file above, then run `sm ui check`)",
        problems.len(),
        if problems.len() == 1 { "" } else { "s" }
    )
}

/// `sm ui check --remote`: the hub's check of the assembled folder. Prints the problems.
pub async fn check_remote(
    api: &impl ProfileApi,
    bundle: &Bundle,
    out: &mut impl Write,
) -> Result<()> {
    let reply = api.check(&bundle.profile).await?;
    match reply.status {
        200 => Ok(()),
        413 | 422 => fail_with(
            out,
            &check::from_hub_errors(bundle, &reply.body),
            "the hub refused the profile",
        ),
        _ => Err(unexpected(api.hub(), &reply)),
    }
}

/// What a push did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    Stored {
        version: i64,
        commit: Option<String>,
    },
    AlreadyThere,
}

/// `sm ui push`: check locally, commit, then `PUT` with `If-Match` of the last pull or push.
/// Without one (a folder that never synced with this hub) it reads first and refuses to replace
/// a different profile unless `force`. On `412` it says to pull. `force` sends no `If-Match`.
pub async fn push(
    dir: &Path,
    api: &impl ProfileApi,
    force: bool,
    out: &mut impl Write,
) -> Result<Pushed> {
    let bundle = files::assemble(dir)?;
    let problems = check::local(&bundle);
    if !problems.is_empty() {
        return fail_with(out, &problems, "not pushed");
    }
    let commit = super::git::commit_all(dir, "sm ui push")?;
    let state = files::load_state(dir);
    let known = (state.hub == api.hub()).then_some(state.etag).flatten();
    let if_match = match (force, known) {
        (true, _) => None,
        (false, Some(etag)) => Some(etag),
        (false, None) => {
            let current = api.get().await?;
            match current.status {
                404 => None,
                200 if current.body["profile"] == bundle.profile => {
                    files::save_state(dir, &state_of(api.hub(), &current.body))?;
                    writeln!(
                        out,
                        "the hub already has this profile (version {})",
                        current.body["version"]
                    )?;
                    return Ok(Pushed::AlreadyThere);
                }
                200 => bail!(
                    "{} already has a UI profile (version {}) this folder has not pulled. \
                     Run `sm ui pull` first (your files are committed, so `git diff HEAD~1` shows \
                     what changes), or `sm ui push --force` to replace it",
                    api.hub(),
                    current.body["version"]
                ),
                _ => return Err(unexpected(api.hub(), &current)),
            }
        }
    };
    let reply = api.put(&bundle.profile, if_match.as_deref()).await?;
    match reply.status {
        200 => {
            let state = state_of(api.hub(), &reply.body);
            files::save_state(dir, &state)?;
            let version = state.version.unwrap_or_default();
            writeln!(
                out,
                "pushed version {version} to {}. The web page and phones pick it up the next time \
                 they come into focus; `sm ui` and the desktop window read this folder directly.",
                api.hub()
            )?;
            Ok(Pushed::Stored { version, commit })
        }
        412 => bail!(
            "the profile on {} changed since this folder last pulled or pushed: run `sm ui pull` \
             first (it commits your files before it writes), or `sm ui push --force` to replace it",
            api.hub()
        ),
        413 | 422 => fail_with(
            out,
            &check::from_hub_errors(&bundle, &reply.body),
            "the hub refused the profile",
        ),
        _ => Err(unexpected(api.hub(), &reply)),
    }
}

fn state_of(hub: &str, body: &Value) -> State {
    State {
        hub: hub.to_owned(),
        etag: body["etag"].as_str().map(str::to_owned),
        version: body["version"].as_i64(),
    }
}

/// What a pull did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pulled {
    Written { version: i64, changed: bool },
    NoneStored,
}

/// `sm ui pull`: commits what the folder has (so nothing is lost), writes the hub's profile out
/// to the files, and commits that. Without git, the files it replaces go to `.sm-ui-backup/`.
pub async fn pull(dir: &Path, api: &impl ProfileApi, out: &mut impl Write) -> Result<Pulled> {
    let reply = api.get().await?;
    match reply.status {
        200 => {}
        404 => {
            files::save_state(
                dir,
                &State {
                    hub: api.hub().to_owned(),
                    ..State::default()
                },
            )?;
            writeln!(
                out,
                "{} has no UI profile for you yet; this folder is unchanged (`sm ui push` uploads it)",
                api.hub()
            )?;
            return Ok(Pulled::NoneStored);
        }
        _ => return Err(unexpected(api.hub(), &reply)),
    }
    let profile = &reply.body["profile"];
    std::fs::create_dir_all(dir)?;
    let changed = files::assemble(dir)?.profile != *profile;
    if changed {
        if super::git::is_repo(dir) && super::git::available() {
            super::git::commit_all(dir, "sm ui: local changes before pull")?;
        } else if let Some(backup) = files::backup(dir, &files::declarative_files(dir)?)? {
            writeln!(out, "kept a copy of your files in {}", backup.display())?;
        }
        files::disassemble(dir, profile)?;
    }
    let state = state_of(api.hub(), &reply.body);
    files::save_state(dir, &state)?;
    let version = state.version.unwrap_or_default();
    if changed {
        super::git::commit_all(
            dir,
            &format!("sm ui pull: version {version} from {}", api.hub()),
        )?;
        writeln!(
            out,
            "pulled version {version} from {} into {}",
            api.hub(),
            dir.display()
        )?;
    } else {
        writeln!(
            out,
            "already up to date with version {version} on {}",
            api.hub()
        )?;
    }
    Ok(Pulled::Written { version, changed })
}

/// `sm ui reset --remote`: `DELETE /v1/ui/profile`; the web page and phones go back to the defaults.
pub async fn reset_remote(dir: &Path, api: &impl ProfileApi, out: &mut impl Write) -> Result<bool> {
    let reply = api.delete().await?;
    if reply.status != 200 {
        return Err(unexpected(api.hub(), &reply));
    }
    let deleted = reply.body["deleted"].as_bool().unwrap_or(false);
    if files::load_state(dir).hub == api.hub() {
        files::save_state(
            dir,
            &State {
                hub: api.hub().to_owned(),
                ..State::default()
            },
        )?;
    }
    if deleted {
        writeln!(
            out,
            "deleted your UI profile on {}: the web page and phones use the defaults. This folder is unchanged.",
            api.hub()
        )?;
    } else {
        writeln!(out, "{} had no UI profile for you", api.hub())?;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

    use super::*;

    /// A hub in memory, with the real check, ETags and If-Match rules of §5.17.
    #[derive(Default)]
    struct FakeHub {
        stored: RefCell<Option<(Value, i64)>>,
        puts: RefCell<Vec<Option<String>>>,
    }

    fn etag(profile: &Value) -> String {
        hub::uiprofile::etag_of(&profile.to_string())
    }

    impl ProfileApi for FakeHub {
        fn hub(&self) -> &str {
            "https://hub.example.com"
        }

        async fn get(&self) -> Result<Reply> {
            Ok(match &*self.stored.borrow() {
                None => Reply {
                    status: 404,
                    etag: None,
                    body: json!({"error": "not_found"}),
                },
                Some((p, v)) => Reply {
                    status: 200,
                    etag: Some(etag(p)),
                    body: json!({"profile": p, "version": v, "etag": etag(p), "updated_at_ms": 1}),
                },
            })
        }

        async fn put(&self, profile: &Value, if_match: Option<&str>) -> Result<Reply> {
            self.puts.borrow_mut().push(if_match.map(str::to_owned));
            let bytes = serde_json::to_vec(profile).unwrap();
            if let Err(problems) = hub::uiprofile::validate::check(&bytes) {
                let r = hub::uiprofile::problems_reply(&problems, false);
                return Ok(Reply {
                    status: r.status,
                    etag: None,
                    body: r.body.unwrap(),
                });
            }
            let mut stored = self.stored.borrow_mut();
            if let Some(wanted) = if_match {
                let current = stored.as_ref().map(|(p, _)| etag(p));
                if current.as_deref() != Some(wanted) {
                    return Ok(Reply {
                        status: 412,
                        etag: None,
                        body: json!({"error": "precondition_failed"}),
                    });
                }
            }
            let version = stored.as_ref().map_or(1, |(_, v)| v + 1);
            *stored = Some((profile.clone(), version));
            let e = etag(profile);
            Ok(Reply {
                status: 200,
                etag: Some(e.clone()),
                body: json!({"version": version, "etag": e, "updated_at_ms": 1}),
            })
        }

        async fn delete(&self) -> Result<Reply> {
            let had = self.stored.borrow_mut().take().is_some();
            Ok(Reply {
                status: 200,
                etag: None,
                body: json!({"deleted": had}),
            })
        }

        async fn check(&self, profile: &Value) -> Result<Reply> {
            let r = hub::uiprofile::check(&serde_json::to_vec(profile).unwrap());
            Ok(Reply {
                status: r.status,
                etag: None,
                body: r.body.unwrap(),
            })
        }
    }

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        files::init(dir.path(), false, crate::uiconfig::PUBLIC_SCHEMA_BASE).unwrap();
        dir
    }

    fn run<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn set_density(dir: &Path, density: &str) {
        let path = dir.join("settings.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        v["density"] = json!(density);
        std::fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }

    #[test]
    fn push_then_push_again_sends_if_match_of_the_last_push() {
        let hub = FakeHub::default();
        let a = folder();
        let mut out = Vec::new();
        assert_eq!(
            run(push(a.path(), &hub, false, &mut out)).unwrap(),
            Pushed::Stored {
                version: 1,
                commit: None
            }
        );
        assert!(
            String::from_utf8_lossy(&out).contains("pushed version 1 to https://hub.example.com")
        );
        set_density(a.path(), "comfortable");
        assert!(matches!(
            run(push(a.path(), &hub, false, &mut out)).unwrap(),
            Pushed::Stored { version: 2, .. }
        ));
        let puts = hub.puts.borrow();
        assert_eq!(
            puts[0], None,
            "the first push read first: nothing stored, no If-Match"
        );
        assert!(puts[1].is_some(), "the second push names the first's etag");
        assert_eq!(files::load_state(a.path()).version, Some(2));
    }

    #[test]
    fn a_stale_folder_gets_412_and_is_told_to_pull() {
        let hub = FakeHub::default();
        let (a, b) = (folder(), folder());
        let mut out = Vec::new();
        run(push(a.path(), &hub, false, &mut out)).unwrap();
        run(pull(b.path(), &hub, &mut out)).unwrap();
        // a pushes again; b's etag is now stale.
        set_density(a.path(), "comfortable");
        run(push(a.path(), &hub, false, &mut out)).unwrap();
        set_density(b.path(), "compact");
        std::fs::write(b.path().join("keys.json"), "{\"palette\": \"mod+p\"}").unwrap();
        let error = run(push(b.path(), &hub, false, &mut out))
            .unwrap_err()
            .to_string();
        assert!(error.contains("run `sm ui pull`"), "{error}");
        // --force replaces it.
        assert!(matches!(
            run(push(b.path(), &hub, true, &mut out)).unwrap(),
            Pushed::Stored { version: 3, .. }
        ));
        assert_eq!(hub.puts.borrow().last().unwrap(), &None);
    }

    #[test]
    fn a_folder_that_never_pulled_does_not_overwrite_another_profile() {
        let hub = FakeHub::default();
        let (a, b) = (folder(), folder());
        let mut out = Vec::new();
        set_density(a.path(), "comfortable");
        run(push(a.path(), &hub, false, &mut out)).unwrap();
        let error = run(push(b.path(), &hub, false, &mut out))
            .unwrap_err()
            .to_string();
        assert!(error.contains("has not pulled"), "{error}");
        // The same profile is not an error.
        set_density(b.path(), "comfortable");
        assert_eq!(
            run(push(b.path(), &hub, false, &mut out)).unwrap(),
            Pushed::AlreadyThere
        );
    }

    #[test]
    fn pull_writes_the_hub_s_profile_and_round_trips() {
        let hub = FakeHub::default();
        let (a, b) = (folder(), folder());
        let mut out = Vec::new();
        assert_eq!(
            run(pull(b.path(), &hub, &mut out)).unwrap(),
            Pulled::NoneStored
        );
        let theme = r##"{"cssVars": {"dark": {"attention": "#ff8a80"}}}"##;
        std::fs::write(a.path().join("themes/red.json"), theme).unwrap();
        set_density(a.path(), "comfortable");
        run(push(a.path(), &hub, false, &mut out)).unwrap();
        assert_eq!(
            run(pull(b.path(), &hub, &mut out)).unwrap(),
            Pulled::Written {
                version: 1,
                changed: true
            }
        );
        assert_eq!(
            files::assemble(b.path()).unwrap().profile,
            files::assemble(a.path()).unwrap().profile
        );
        assert!(b.path().join("themes/red.json").is_file());
        assert_eq!(
            run(pull(b.path(), &hub, &mut out)).unwrap(),
            Pulled::Written {
                version: 1,
                changed: false
            }
        );
        if crate::uiconfig::git::available() {
            assert!(!crate::uiconfig::git::dirty(b.path()).unwrap());
        }
    }

    #[test]
    fn a_bad_folder_is_not_pushed_and_hub_errors_point_at_files() {
        let hub = FakeHub::default();
        let a = folder();
        let mut out = Vec::new();
        std::fs::write(
            a.path().join("layouts/main.json"),
            r#"{"home": {"groups": [{"id": "working"}]}}"#,
        )
        .unwrap();
        let error = run(push(a.path(), &hub, false, &mut out))
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("not pushed: 1 problem"), "{error}");
        assert!(String::from_utf8_lossy(&out).starts_with("layouts/main.json: /home/groups: "));
        assert!(hub.puts.borrow().is_empty());
        // The hub's 422 maps the same way (as if the local check had missed it).
        let bundle = files::assemble(a.path()).unwrap();
        let mut out = Vec::new();
        assert!(run(check_remote(&hub, &bundle, &mut out)).is_err());
        assert!(String::from_utf8_lossy(&out).starts_with("layouts/main.json: /home/groups: "));
    }

    #[test]
    fn reset_remote_deletes_and_forgets_the_etag() {
        let hub = FakeHub::default();
        let a = folder();
        let mut out = Vec::new();
        run(push(a.path(), &hub, false, &mut out)).unwrap();
        assert!(run(reset_remote(a.path(), &hub, &mut out)).unwrap());
        assert_eq!(files::load_state(a.path()).etag, None);
        assert!(!run(reset_remote(a.path(), &hub, &mut out)).unwrap());
        // The next push starts over at version 1 without If-Match.
        assert!(matches!(
            run(push(a.path(), &hub, false, &mut out)).unwrap(),
            Pushed::Stored { version: 1, .. }
        ));
    }
}
