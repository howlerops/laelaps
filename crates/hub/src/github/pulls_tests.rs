//! APP-005: how a task's pull requests stand, and merging one, against a stand-in for GitHub.

use std::cell::RefCell;
use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::accounts::{self, AccountsHttp, Call, Linked};
use super::app::GithubResponse;
use super::pulls::{self, Merge};
use crate::auth::Principal;
use crate::auth::github::Grant;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::db::{Db, Role};
use crate::secrets::envelope::{Keyring, MasterKey};
use crate::threads::ApiError;

/// GitHub with one repo and one pull request. A token is the login it is of.
struct Github {
    /// Who reaches the repo, and whether they can push.
    people: BTreeMap<&'static str, bool>,
    repo: Value,
    pull: Value,
    checks: Option<Value>,
    statuses: Value,
    /// What a merge answers instead of doing it.
    refuse: Option<u16>,
    done: Vec<String>,
}

struct Stand(RefCell<Github>);

impl AccountsHttp for Stand {
    async fn send(&self, call: Call<'_>) -> Result<GithubResponse, String> {
        let mut github = self.0.borrow_mut();
        let answer = |status: u16, body: Value| Ok(GithubResponse { status, body });
        match call {
            Call::Get { path, token } => {
                let Some(push) = github.people.get(token) else {
                    return answer(404, Value::Null);
                };
                match path {
                    "/repos/acme/bars" => {
                        let mut repo = github.repo.clone();
                        repo["permissions"] = json!({ "push": push, "pull": true });
                        answer(200, repo)
                    }
                    "/repos/acme/bars/pulls/1" => answer(200, github.pull.clone()),
                    "/repos/acme/bars/commits/c0ffee/check-runs?per_page=100" => {
                        match &github.checks {
                            Some(runs) => answer(200, json!({ "check_runs": runs })),
                            None => answer(403, Value::Null),
                        }
                    }
                    "/repos/acme/bars/commits/c0ffee/status?per_page=100" => answer(
                        200,
                        json!({ "statuses": github.statuses, "total_count": 0 }),
                    ),
                    _ => panic!("{path}"),
                }
            }
            Call::Change {
                method,
                path,
                token,
                body,
            } => {
                assert_eq!(github.people.get(token), Some(&true));
                let how = body["merge_method"].as_str().unwrap_or("ready");
                github.done.push(format!("{method} {path} {token} {how}"));
                match path {
                    "/graphql" => {
                        assert_eq!(body["variables"]["id"], "PR_1");
                        github.pull["draft"] = false.into();
                        answer(
                            200,
                            json!({ "data": { "markPullRequestReadyForReview": {
                                "pullRequest": { "isDraft": false } } } }),
                        )
                    }
                    "/repos/acme/bars/pulls/1/merge" => {
                        assert_eq!(
                            (github.pull["draft"].clone(), &body["sha"]),
                            (json!(false), &json!("c0ffee"))
                        );
                        if let Some(status) = github.refuse {
                            return answer(status, json!({ "message": "no" }));
                        }
                        github.pull["merged"] = true.into();
                        github.pull["state"] = "closed".into();
                        answer(200, json!({ "merged": true }))
                    }
                    _ => panic!("{path}"),
                }
            }
            _ => panic!("no token here runs out"),
        }
    }
}

struct World {
    db: Fake,
    keys: Keyring,
    github: Stand,
    ann: Principal,
}

impl World {
    /// Ann with an account that only reads the repo, and one that can push to it.
    fn new() -> Self {
        let db = Fake::new();
        let ann = seed_org(&db, "org_1", "usr_ann");
        let keys = Keyring {
            current: MasterKey::from_bytes([7; 32]),
            previous: None,
        };
        for (id, login) in [(1, "ann-reads"), (2, "ann-pushes")] {
            let grant = Grant {
                access: login.to_owned(),
                access_expires_ms: None,
                refresh: None,
                refresh_expires_ms: None,
            };
            let sealed = accounts::seal_grant(Some(&keys), "usr_ann", id, &grant);
            let made = accounts::upsert(&db, "usr_ann", Some("org_1"), id, login, &sealed, T0 + id);
            block_on(made).expect("account");
        }
        for sql in [
            "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES ('th_1', 'org_1', 'mch_1')",
            "INSERT INTO task_links (org_id, thread_id, kind, url, repo, number) VALUES ('org_1', \
             'th_1', 'pull_request', 'https://github.com/acme/bars/pull/1', 'acme/bars', 1)",
        ] {
            block_on(db.execute(sql, &[])).expect(sql);
        }
        let github = Github {
            people: BTreeMap::from([("ann-reads", false), ("ann-pushes", true)]),
            repo: json!({ "allow_squash_merge": true, "allow_merge_commit": true }),
            pull: json!({
                "node_id": "PR_1", "title": "Bars", "state": "open", "merged": false, "draft": true,
                "mergeable": true, "mergeable_state": "draft", "head": { "sha": "c0ffee" },
                "base": { "ref": "main" }, "changed_files": 12, "additions": 300, "deletions": 4,
            }),
            checks: Some(json!([])),
            statuses: json!([]),
            refuse: None,
            done: Vec::new(),
        };
        Self {
            db,
            keys,
            github: Stand(RefCell::new(github)),
            ann,
        }
    }

    fn github(&self) -> std::cell::RefMut<'_, Github> {
        self.github.0.borrow_mut()
    }

    fn linked(&self) -> Linked<'_, Fake, Stand> {
        Linked {
            db: &self.db,
            keys: Some(&self.keys),
            client: None,
            http: &self.github,
        }
    }

    fn look(&self) -> Value {
        let all = block_on(pulls::list(&self.linked(), &self.ann, "th_1", T0)).expect("list");
        assert_eq!(all["pulls"].as_array().map(Vec::len), Some(1));
        all["pulls"][0].clone()
    }

    fn merge(&self, number: i64, head: &str) -> Result<Value, ApiError> {
        let what = Merge {
            thread_id: "th_1",
            repo: "Acme/Bars",
            number,
            head,
        };
        block_on(pulls::merge(&self.linked(), &self.ann, what, T0))
    }
}

#[test]
fn a_person_merges_what_the_task_opened_as_themselves() {
    let w = World::new();
    let one = w.look();
    assert_eq!(
        one,
        json!({ "repo": "acme/bars", "number": 1, "title": "Bars", "state": "open",
            "head": "c0ffee", "into": "main", "files": 12, "added": 300, "removed": 4,
            "checks": "none", "can_merge": true, "stop": null })
    );
    let one = w.merge(1, "c0ffee").expect("merge");
    assert_eq!(
        (&one["state"], &one["can_merge"]),
        (&json!("merged"), &json!(false))
    );
    // The draft mark first, then the merge, both with the account that can push.
    assert_eq!(
        w.github().done,
        [
            "POST /graphql ann-pushes ready",
            "PUT /repos/acme/bars/pulls/1/merge ann-pushes squash",
        ]
    );
    assert_eq!(w.look()["state"], "merged");
    assert_eq!(w.merge(1, "c0ffee").unwrap_err().code, "merged");
    let sql = "SELECT detail_json FROM audit_log WHERE action = 'pull.merge'";
    let rows = block_on(w.db.query(sql, &[])).expect("audit");
    assert!(
        rows.len() == 1
            && rows[0]["detail_json"]
                .as_str()
                .expect("detail")
                .contains("\"ok\":true")
    );
}

#[test]
fn what_stands_in_the_way_is_said_and_nothing_is_changed() {
    let w = World::new();
    let run = |name: &str, status: &str, conclusion: Value| json!({ "name": name, "status": status, "conclusion": conclusion });
    let ok = run("ui", "completed", json!("success"));
    let cases: [(&str, Value, Option<Value>, &str, &str); 7] = [
        (
            "mergeable",
            json!(false),
            Some(json!([])),
            "conflicts",
            "none",
        ),
        (
            "mergeable_state",
            json!("blocked"),
            Some(json!([ok])),
            "blocked",
            "passed",
        ),
        (
            "mergeable_state",
            json!("clean"),
            Some(json!([ok, run("linux", "completed", json!("failure"))])),
            "checks_failed",
            "failed",
        ),
        (
            "mergeable_state",
            json!("clean"),
            Some(json!([ok, run("linux", "queued", Value::Null)])),
            "checks_running",
            "running",
        ),
        (
            "state",
            json!("closed"),
            Some(json!([])),
            "closed",
            "hidden",
        ),
        // It goes through where GitHub doesn't show them: GitHub's own rules still hold.
        ("mergeable_state", json!("clean"), None, "", "hidden"),
        (
            "mergeable_state",
            json!("clean"),
            Some(json!([ok])),
            "",
            "passed",
        ),
    ];
    let whole = w.github().pull.clone();
    for (field, value, checks, code, shown) in cases {
        let mut pull = whole.clone();
        pull[field] = value;
        w.github().pull = pull;
        w.github().checks = checks;
        let one = w.look();
        assert_eq!(one["checks"], shown, "{code}");
        assert_eq!(one["stop"]["code"].as_str().unwrap_or_default(), code);
        assert_eq!(one["can_merge"], code.is_empty());
        if !code.is_empty() {
            assert_eq!(w.merge(1, "c0ffee").unwrap_err().code, code);
        }
    }
    // Another commit than they saw, another pull request than the task's, and no right to change it.
    assert_eq!(w.merge(1, "beef").unwrap_err().code, "changed");
    assert_eq!(w.merge(2, "c0ffee").unwrap_err().status, 404);
    w.github().people.insert("ann-pushes", false);
    assert_eq!(w.merge(1, "c0ffee").unwrap_err().code, "no_access");
    w.github().people.clear();
    assert_eq!(w.look()["state"], "unseen");
    assert_eq!(w.merge(1, "c0ffee").unwrap_err().code, "no_access");
    assert!(w.github().done.is_empty());
    let mut other = w.ann.clone();
    other.role = Role::Viewer;
    let what = Merge {
        thread_id: "th_1",
        repo: "acme/bars",
        number: 1,
        head: "c0ffee",
    };
    assert_eq!(
        block_on(pulls::merge(&w.linked(), &other, what, T0))
            .unwrap_err()
            .status,
        403
    );
    other.org_id = "org_2".to_owned();
    assert_eq!(
        block_on(pulls::list(&w.linked(), &other, "th_1", T0))
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn what_github_says_at_the_merge_counts() {
    for (status, code) in [(405, "blocked"), (409, "changed"), (500, "upstream_error")] {
        let w = World::new();
        w.github().refuse = Some(status);
        assert_eq!(w.merge(1, "c0ffee").unwrap_err().code, code);
        assert_eq!(w.github().pull["merged"], false);
    }
    let w = World::new();
    w.github().repo = json!({ "allow_squash_merge": false, "allow_merge_commit": false });
    w.github().pull["draft"] = false.into();
    w.merge(1, "c0ffee").expect("merge");
    assert_eq!(
        w.github().done,
        ["PUT /repos/acme/bars/pulls/1/merge ann-pushes rebase"]
    );
}

#[test]
fn a_tool_that_reports_by_status_counts_like_a_check() {
    let w = World::new();
    let ok = json!([{ "name": "ui", "status": "completed", "conclusion": "success" }]);
    w.github().checks = Some(ok);
    for (state, shown) in [
        ("success", "passed"),
        ("pending", "running"),
        ("error", "failed"),
    ] {
        w.github().statuses = json!([{ "context": "deploy/preview", "state": state }]);
        assert_eq!(w.look()["checks"], shown);
    }
    let words = w.merge(1, "c0ffee").unwrap_err().message;
    assert!(words.contains("deploy/preview"), "{words}");
}
