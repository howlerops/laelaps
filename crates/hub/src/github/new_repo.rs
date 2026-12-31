//! APP-006: a new private repo for an app, made when a person builds an idea that has none yet
//! (client-api.md §5.19), so that nobody has to go to GitHub for it.
//!
//! The GitHub App makes it, with the one permission that allows making repos and nothing else on them. It
//! is offered only to somebody whose own GitHub account sees the app on that organization, and only where
//! an owner of the organization gave the app that permission. It is always private.

use serde_json::{Value, json};

use super::accounts::{AccountsHttp, Linked, can_push, makes_repos_in};
use super::app::AppTokens;
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, Role};
use crate::threads::ApiError;
use crate::workspaces::repos::valid_owner;

const NAME_MAX: usize = 50;
/// Most names that are tried: `bars`, `bars-2`, …
const TRIES: usize = 9;

/// A repo's name from the title of what it is for.
fn name_of(title: &str) -> String {
    let mut name = String::new();
    for c in title.to_lowercase().chars() {
        if name.len() >= NAME_MAX {
            break;
        }
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches('-');
    if name.is_empty() { "app" } else { name }.to_owned()
}

#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    /// The organization it goes in.
    pub owner: &'a str,
    /// What it is for, in a few words.
    pub title: &'a str,
}

/// `POST /v1/github/repos` `{owner, title}`: `{repo, push}`; `push` is whether the caller's own GitHub
/// account can push to it, which a task on it needs.
pub async fn make<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    app: &dyn AppTokens,
    caller: &Principal,
    what: Wanted<'_>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let title: String = what.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    if !valid_owner(what.owner) || title.is_empty() {
        return Err(ApiError::invalid_request(
            "owner is an organization on GitHub, and title what the repo is for",
        ));
    }
    let installation = makes_repos_in(linked, &caller.user_id, what.owner, now_ms).await?;
    let installation = installation.ok_or_else(|| {
        let owner = what.owner;
        let words = format!(
            "Laelaps can't make repos in {owner} for you: its GitHub App needs the permission \
             \"Repository creation\" there, and your own GitHub account has to be connected"
        );
        ApiError::new(409, "no_access", words)
    })?;
    let base = name_of(&title);
    let at = u64::try_from(now_ms).unwrap_or_default();
    for n in 1..=TRIES {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let wanted = (what.owner, name.as_str(), title.as_str());
        if !app.make_repo(installation, wanted, at).await? {
            continue;
        }
        let repo = format!("{}/{name}", what.owner);
        let detail = json!({ "repo": repo });
        let event = Event::by(caller, "github.repo.create", "repo", &repo, "", detail);
        audit::record(linked.db, &event).await?;
        let push = can_push(linked, &caller.user_id, &repo, now_ms).await;
        return Ok(json!({ "repo": repo, "push": push.unwrap_or(false) }));
    }
    let words = format!("{} has repos of that name already. Pick one", what.owner);
    Err(ApiError::new(409, "name_taken", words))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::Pin;

    use super::*;
    use crate::auth::github::Grant;
    use crate::auth::test_db::{Fake, T0, block_on, seed_org};
    use crate::github::accounts::{self, Call};
    use crate::github::app::{AppToken, GithubResponse};
    use crate::secrets::envelope::{Keyring, MasterKey};

    #[derive(Debug, Default)]
    struct App {
        taken: Vec<&'static str>,
        made: RefCell<Vec<String>>,
    }

    impl AppTokens for App {
        fn token<'a>(
            &'a self,
            _: &'a str,
            _: &'a [String],
            _: u64,
        ) -> Pin<Box<dyn Future<Output = Result<AppToken, ApiError>> + 'a>> {
            panic!("no token of a repo is needed")
        }

        fn grant_key(&self) -> Option<[u8; 32]> {
            None
        }

        fn make_repo<'a>(
            &'a self,
            installation: u64,
            (owner, name, _): (&'a str, &'a str, &'a str),
            _: u64,
        ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
            assert_eq!(installation, 7);
            let free = !self.taken.contains(&name);
            if free {
                self.made.borrow_mut().push(format!("{owner}/{name}"));
            }
            Box::pin(std::future::ready(Ok(free)))
        }
    }

    /// GitHub, with the app on two organizations and one person.
    struct Github;

    impl AccountsHttp for Github {
        async fn send(&self, call: Call<'_>) -> Result<GithubResponse, String> {
            let Call::Get { path, .. } = call else {
                panic!("only reads here")
            };
            let on = |id: u64, owner: &str, kind: &str, level: &str| {
                json!({ "id": id, "account": { "login": owner, "type": kind },
                    "permissions": { "contents": "write", "repository_creation": level } })
            };
            let body = if path.starts_with("/user/installations?") {
                json!({ "installations": [
                    on(5, "closed", "Organization", "read"),
                    on(6, "ann", "User", "write"),
                    on(7, "acme", "Organization", "write"),
                ] })
            } else {
                json!({ "permissions": { "push": path == "/repos/acme/sorting-visualizer" } })
            };
            Ok(GithubResponse { status: 200, body })
        }
    }

    fn make_in(
        app: &App,
        role: Role,
        connected: bool,
        owner: &str,
        title: &str,
    ) -> Result<Value, ApiError> {
        let db = Fake::new();
        let mut ann = seed_org(&db, "org_1", "usr_ann");
        ann.role = role;
        let keys = Keyring {
            current: MasterKey::from_bytes([7; 32]),
            previous: None,
        };
        if connected {
            let grant = Grant {
                access: "ann".to_owned(),
                access_expires_ms: None,
                refresh: None,
                refresh_expires_ms: None,
            };
            let sealed = accounts::seal_grant(Some(&keys), "usr_ann", 1, &grant);
            block_on(accounts::upsert(
                &db, "usr_ann", None, 1, "ann", &sealed, T0,
            ))
            .expect("account");
        }
        let linked = Linked {
            db: &db,
            keys: Some(&keys),
            client: None,
            http: &Github,
        };
        block_on(make(&linked, app, &ann, Wanted { owner, title }, T0))
    }

    #[test]
    fn a_repo_is_made_private_where_the_app_may_and_takes_a_free_name() {
        let app = App::default();
        let made = make_in(&app, Role::Member, true, "acme", " Sorting  visualizer! ");
        assert_eq!(
            made,
            Ok(json!({ "repo": "acme/sorting-visualizer", "push": true }))
        );
        let app = App {
            taken: vec!["bars", "bars-2"],
            ..App::default()
        };
        let made = make_in(&app, Role::Member, true, "acme", "Bars");
        // It is theirs to push to only once somebody lets them.
        assert_eq!(made, Ok(json!({ "repo": "acme/bars-3", "push": false })));
        assert_eq!(*app.made.borrow(), ["acme/bars-3"]);
    }

    #[test]
    fn nothing_is_made_where_the_person_or_the_app_may_not() {
        let app = App::default();
        for (role, connected, owner, title, status) in [
            (Role::Viewer, true, "acme", "Bars", 403),
            (Role::Member, false, "acme", "Bars", 409),
            (Role::Member, true, "closed", "Bars", 409),
            (Role::Member, true, "ann", "Bars", 409),
            (Role::Member, true, "elsewhere", "Bars", 409),
            (Role::Member, true, "../x", "Bars", 400),
            (Role::Member, true, "acme", " ", 400),
        ] {
            let error = make_in(&app, role, connected, owner, title).unwrap_err();
            assert_eq!(error.status, status, "{owner}: {}", error.message);
        }
        assert!(app.made.borrow().is_empty());
        for (title, name) in [
            ("Ünïcode", "n-code"),
            ("!!", "app"),
            (&"ab ".repeat(40), &"ab-".repeat(17)[..50]),
        ] {
            assert_eq!(name_of(title), name.trim_matches('-'));
        }
    }
}
