//! APP-005: the pull requests of a task, for people who don't go to GitHub (client-api.md §5.2e): how
//! each one stands, and merging it.
//!
//! Everything is asked and done with the caller's own connected GitHub account (`accounts`), never with
//! the app's own access: a person merges here exactly what GitHub lets them merge there, and it is their
//! name on it. Only pull requests a task opened are here (`task_links`), and only a person's press merges.

use serde_json::{Value, json};

use super::accounts::{Account, AccountsHttp, Linked, accounts_of, split_repo, upstream};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, Role};
use crate::threads::ApiError;

/// Most pull requests of one task that are looked up.
const PULLS_MAX: usize = 10;
/// Most names of failed checks that are answered.
const NAMES_MAX: usize = 5;

fn conflict(code: &'static str, words: impl Into<String>) -> ApiError {
    ApiError::new(409, code, words)
}

/// One pull request of a task: `owner/name` and its number.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pull {
    repo: String,
    number: i64,
}

impl Pull {
    fn path(&self) -> String {
        format!("/repos/{}/pulls/{}", self.repo, self.number)
    }
}

/// The task's pull requests, for a member of its org.
async fn of_thread(
    db: &impl Db,
    caller: &Principal,
    thread_id: &str,
) -> Result<Vec<Pull>, ApiError> {
    let links = super::list(db, caller, thread_id).await?;
    let links = links["links"].as_array().cloned().unwrap_or_default();
    let pull = |link: &Value| {
        let repo = link["repo"].as_str().filter(|r| split_repo(r).is_some())?;
        (link["kind"] == "pull_request").then(|| Pull {
            repo: repo.to_owned(),
            number: link["number"].as_i64().unwrap_or_default(),
        })
    };
    Ok(links.iter().filter_map(pull).take(PULLS_MAX).collect())
}

/// What the checks of a commit came to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Checks {
    None,
    Running,
    Passed,
    Failed(Vec<String>),
    /// GitHub did not let this account see them.
    Hidden,
}

/// Of a commit's check runs and its statuses, the two ways a tool reports on GitHub. `None`: not shown.
fn checks_of(runs: Option<&Value>, statuses: Option<&Value>) -> Checks {
    let whole = |answer: Option<&Value>, list: &str| {
        answer.is_some_and(|answer| {
            let seen = answer[list].as_array().map_or(0, Vec::len);
            answer["total_count"]
                .as_u64()
                .is_none_or(|all| all <= seen as u64)
        })
    };
    let all_seen = whole(runs, "check_runs") && whole(statuses, "statuses");
    let list = |answer: Option<&Value>, name: &str| {
        let all = answer.and_then(|answer| answer[name].as_array().cloned());
        all.unwrap_or_default()
    };
    let runs = list(runs, "check_runs");
    let statuses = list(statuses, "statuses");
    let is = |run: &Value, field: &str, any: &[&str]| {
        run[field]
            .as_str()
            .is_some_and(|value| any.contains(&value))
    };
    let bad = ["failure", "timed_out", "cancelled", "action_required"];
    let failed: Vec<String> = runs
        .iter()
        .filter(|run| is(run, "conclusion", &bad))
        .map(|run| &run["name"])
        .chain(
            statuses
                .iter()
                .filter(|one| is(one, "state", &["failure", "error"]))
                .map(|one| &one["context"]),
        )
        .filter_map(|name| name.as_str().map(str::to_owned))
        .take(NAMES_MAX)
        .collect();
    if !failed.is_empty() {
        Checks::Failed(failed)
    } else if runs.iter().any(|run| !is(run, "status", &["completed"]))
        || statuses.iter().any(|one| is(one, "state", &["pending"]))
    {
        Checks::Running
    } else if !all_seen {
        Checks::Hidden
    } else if runs.is_empty() && statuses.is_empty() {
        Checks::None
    } else {
        Checks::Passed
    }
}

/// One pull request as GitHub has it, seen by an account that reaches it.
struct Seen {
    account: Account,
    push: bool,
    repo: Value,
    pull: Value,
    checks: Checks,
}

impl Seen {
    fn head(&self) -> &str {
        self.pull["head"]["sha"].as_str().unwrap_or_default()
    }

    /// Why it can't be merged now, as `(code, words)`; `None` when it can.
    fn stop(&self) -> Option<(&'static str, String)> {
        let says = |code, words: &str| Some((code, words.to_owned()));
        let standing = self.pull["mergeable_state"].as_str().unwrap_or_default();
        if self.pull["merged"] == true {
            return says("merged", "it is merged already");
        }
        if self.pull["state"] != "open" {
            return says("closed", "it was closed on GitHub without being merged");
        }
        if !self.push {
            return says(
                "no_access",
                "your GitHub account can look at this repo, but not change it",
            );
        }
        if standing == "dirty" || self.pull["mergeable"] == false {
            return says(
                "conflicts",
                "the repo changed in the same places meanwhile. Ask in the task to bring it up to date",
            );
        }
        match &self.checks {
            Checks::Failed(names) => Some((
                "checks_failed",
                format!(
                    "a check failed: {}. Ask in the task for a fix",
                    names.join(", ")
                ),
            )),
            Checks::Running => says("checks_running", "its checks are still running"),
            _ if standing == "blocked" || standing == "behind" => says(
                "blocked",
                "the repo's rules on GitHub ask for something first, like a review",
            ),
            _ => None,
        }
    }

    fn json(&self) -> Value {
        let checks = match &self.checks {
            Checks::None => "none",
            Checks::Running => "running",
            Checks::Passed => "passed",
            Checks::Failed(_) => "failed",
            Checks::Hidden => "hidden",
        };
        let state = if self.pull["merged"] == true {
            "merged"
        } else if self.pull["state"] == "open" {
            "open"
        } else {
            "closed"
        };
        let stop = self.stop();
        json!({
            "title": self.pull["title"],
            "state": state,
            "head": self.head(),
            "into": self.pull["base"]["ref"],
            "files": self.pull["changed_files"],
            "added": self.pull["additions"],
            "removed": self.pull["deletions"],
            "checks": checks,
            "can_merge": stop.is_none(),
            "stop": stop.map(|(code, words)| json!({ "code": code, "words": words })),
        })
    }
}

/// Looks one up with the first of the caller's accounts that can push to its repo, else with the first
/// that reaches it; `None` when none does.
async fn see<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    accounts: &[Account],
    pull: &Pull,
    now_ms: i64,
) -> Result<Option<Seen>, ApiError> {
    let mut found: Option<(&Account, bool, Value)> = None;
    let mut unreachable = None;
    for account in accounts {
        let path = format!("/repos/{}", pull.repo);
        match linked.get(account, &path, now_ms).await {
            Ok(Some(answer)) if answer.status == 200 => {
                let push = answer.body.pointer("/permissions/push") == Some(&json!(true));
                if push || found.is_none() {
                    found = Some((account, push, answer.body));
                }
                if push {
                    break;
                }
            }
            Ok(_) => {}
            Err(error) => unreachable = Some(error),
        }
    }
    let Some((account, push, repo)) = found else {
        return unreachable.map_or(Ok(None), Err);
    };
    let answer = linked.get(account, &pull.path(), now_ms).await?;
    let Some(answer) = answer.filter(|answer| answer.status == 200) else {
        return Ok(None);
    };
    let sha = answer.body["head"]["sha"].as_str().unwrap_or_default();
    let mut reports = [None, None];
    if answer.body["state"] == "open" {
        for (report, what) in reports.iter_mut().zip(["check-runs", "status"]) {
            let path = format!("/repos/{}/commits/{sha}/{what}?per_page=100", pull.repo);
            if let Ok(Some(found)) = linked.get(account, &path, now_ms).await
                && found.status == 200
            {
                *report = Some(found.body);
            }
        }
    }
    let checks = checks_of(reports[0].as_ref(), reports[1].as_ref());
    Ok(Some(Seen {
        account: account.clone(),
        push,
        repo,
        pull: answer.body,
        checks,
    }))
}

/// `GET /v1/threads/{thread_id}/pulls`: `{pulls}`, one for each pull request the task opened, as GitHub
/// has it now. One that none of the caller's GitHub accounts reaches is there with `state: "unseen"`.
pub async fn list<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    thread_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let mut pulls = Vec::new();
    let all = of_thread(linked.db, caller, thread_id).await?;
    let accounts = if all.is_empty() {
        Vec::new()
    } else {
        accounts_of(linked.db, &caller.user_id).await?
    };
    for pull in all {
        // One that GitHub doesn't answer for now says so; the others are answered.
        let mut one = match see(linked, &accounts, &pull, now_ms).await {
            Ok(Some(seen)) => seen.json(),
            Ok(None) | Err(_) => json!({ "state": "unseen", "can_merge": false }),
        };
        one["repo"] = pull.repo.as_str().into();
        one["number"] = pull.number.into();
        pulls.push(one);
    }
    Ok(json!({ "pulls": pulls }))
}

/// Which pull request a person agreed to merge, and the commit they saw it at.
#[derive(Debug, Clone, Copy)]
pub struct Merge<'a> {
    pub thread_id: &'a str,
    pub repo: &'a str,
    pub number: i64,
    pub head: &'a str,
}

/// `POST /v1/threads/{thread_id}/pulls/merge` `{repo, number, head}`: merges it, as the caller. Answers it
/// as [`list`] does.
pub async fn merge<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    what: Merge<'_>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let all = of_thread(linked.db, caller, what.thread_id).await?;
    let pull = all
        .into_iter()
        .find(|pull| pull.number == what.number && pull.repo.eq_ignore_ascii_case(what.repo));
    let pull = pull.ok_or_else(|| ApiError::not_found("no such pull request in this task"))?;
    let accounts = accounts_of(linked.db, &caller.user_id).await?;
    let seen = see(linked, &accounts, &pull, now_ms).await?;
    let seen = seen.ok_or_else(|| {
        conflict(
            "no_access",
            "none of your connected GitHub accounts reaches this repo",
        )
    })?;
    if let Some((code, words)) = seen.stop() {
        return Err(conflict(code, words));
    }
    if seen.head() != what.head {
        return Err(conflict(
            "changed",
            "the task changed its code since you looked. Look again, then decide",
        ));
    }
    if seen.pull["draft"] == true {
        ready(linked, &seen, now_ms).await?;
    }
    // One commit for the task where the repo allows it: what the task tried on the way is noise.
    let how = [
        ("squash", "allow_squash_merge"),
        ("merge", "allow_merge_commit"),
        ("rebase", "allow_rebase_merge"),
    ];
    let how = how.iter().find(|(_, allowed)| seen.repo[*allowed] != false);
    let how = how.map_or("merge", |(how, _)| how);
    let body = json!({ "sha": seen.head(), "merge_method": how });
    let path = format!("{}/merge", pull.path());
    let answer = linked
        .call(&seen.account, ("PUT", &path, &body), now_ms)
        .await;
    // `null` where no answer came: it may be merged.
    let status = match &answer {
        Ok(answer) => Some(answer.as_ref().map_or(401, |answer| answer.status)),
        Err(_) => None,
    };
    let ok = status.map(|status| status == 200);
    let detail = json!({ "repo": pull.repo, "number": pull.number, "head": seen.head(), "ok": ok });
    let event = Event::by(caller, "pull.merge", "thread", what.thread_id, "", detail);
    audit::record(linked.db, &event).await?;
    answer?;
    match status.unwrap_or_default() {
        200 => {}
        401 => {
            return Err(conflict(
                "no_access",
                "your GitHub sign-in ran out. Connect GitHub again in Settings",
            ));
        }
        409 => {
            return Err(conflict(
                "changed",
                "the task changed its code since you looked. Look again, then decide",
            ));
        }
        403 | 404 | 405 | 422 => {
            return Err(conflict(
                "blocked",
                "GitHub doesn't take it yet: the repo's rules ask for something first, like checks or \
                 a review",
            ));
        }
        _ => return Err(upstream("GitHub didn't answer. Try again in a moment")),
    }
    // GitHub's word that it is merged, whatever its next answer still says.
    let mut one = seen.json();
    one["state"] = "merged".into();
    one["can_merge"] = false.into();
    one["repo"] = pull.repo.into();
    one["number"] = pull.number.into();
    Ok(one)
}

/// Takes the draft mark off: GitHub merges no draft, and the task always opens one.
async fn ready<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    seen: &Seen,
    now_ms: i64,
) -> Result<(), ApiError> {
    let query = "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) \
         { pullRequest { isDraft } } }";
    let body = json!({ "query": query, "variables": { "id": seen.pull["node_id"] } });
    let answer = linked
        .call(&seen.account, ("POST", "/graphql", &body), now_ms)
        .await?;
    let draft = "/data/markPullRequestReadyForReview/pullRequest/isDraft";
    let done = answer.is_some_and(|answer| answer.body.pointer(draft) == Some(&json!(false)));
    if done {
        Ok(())
    } else {
        Err(conflict(
            "blocked",
            "GitHub didn't let you take its draft mark off, so it can't be merged from here",
        ))
    }
}
