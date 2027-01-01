//! M6-001 (sandbox only): when a run finishes successfully, push each repo of the workspace whose
//! tree changed and open one draft pull request per repo (`sidecar::repo::pr`), then tell the
//! hub of each new one with a `Custom{name: "pr_opened"}` event on the thread (turn-event.md
//! §4.8). The hub records it as the task's link and notifies once per pull request. A repo whose
//! flow failed gets a `Custom{name: "pr_failed"}` with a short scrubbed reason instead (M1A-017a),
//! and one with nothing to review a `Custom{name: "pr_unchanged"}`, so the task's page can say why
//! no pull request came (M7-012e).
//!
//! The work runs on a thread of its own, one run at a time, so neither the tunnel nor the next
//! turn waits for git or GitHub. Git runs as the harness user with no credential; the outbound
//! handler adds the GitHub token at the edge for the workspace's repos only. A later push to a
//! pull request that is already open sends nothing up.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use protocol::turn_event::{Custom, Envelope, format_timestamp};
use serde_json::json;
use sidecar::repo::pr::{GithubApi, PullRequest, TaskRef, failure_reason, publish};
use sidecar::repo::{CommandGit, Git, GithubIssues, RepoPlan};

use crate::tunnel::TunnelSink;

/// The `pr_opened` event for one new pull request: thread-scoped (no task or run id: the run has
/// ended), the task in its value.
pub fn pr_opened_event(
    thread_id: &str,
    task_id: Option<&str>,
    plan: &RepoPlan,
    pull: &PullRequest,
    now_ms: u64,
) -> Envelope {
    let value = json!({
        "task_id": task_id,
        "repo": plan.repo,
        "number": pull.number,
        "url": pull.url,
        "draft": pull.draft,
    });
    Envelope::new(
        thread_id,
        None,
        None,
        format_timestamp(now_ms),
        Custom {
            name: Custom::PR_OPENED.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
        },
    )
}

/// The `pr_failed` event for one repo whose flow failed (M1A-017a): thread-scoped like
/// [`pr_opened_event`], with the repo and a reason from [`failure_reason`] (one bounded line, no
/// credential, no URL path).
pub fn pr_failed_event(
    thread_id: &str,
    task_id: Option<&str>,
    plan: &RepoPlan,
    reason: &str,
    now_ms: u64,
) -> Envelope {
    // `code` names a refusal the page explains in its own words (Dec 27: a CI file).
    let code = sidecar::repo::pr::is_workflow_refusal(reason).then_some("ci_files");
    let value = json!({
        "task_id": task_id,
        "repo": plan.repo,
        "branch": plan.work_branch,
        "reason": failure_reason(reason),
        "code": code,
    });
    Envelope::new(
        thread_id,
        None,
        None,
        format_timestamp(now_ms),
        Custom {
            name: Custom::PR_FAILED.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
        },
    )
}

/// The `repo_clone_failed` event for one repo the workspace could not clone (Dec 29): thread-scoped
/// like [`pr_failed_event`], with the repo and a reason already scrubbed to one short line
/// (`sidecar::repo::failed_clones`).
pub fn clone_failed_event(
    thread_id: &str,
    task_id: Option<&str>,
    repo: &str,
    reason: &str,
    now_ms: u64,
) -> Envelope {
    let value = json!({ "task_id": task_id, "repo": repo, "reason": failure_reason(reason) });
    Envelope::new(
        thread_id,
        None,
        None,
        format_timestamp(now_ms),
        Custom {
            name: Custom::REPO_CLONE_FAILED.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
        },
    )
}

/// The `pr_unchanged` event for one repo with nothing to review after a run (M7-012e).
pub fn pr_unchanged_event(
    thread_id: &str,
    task_id: Option<&str>,
    plan: &RepoPlan,
    now_ms: u64,
) -> Envelope {
    let value = json!({ "task_id": task_id, "repo": plan.repo });
    Envelope::new(
        thread_id,
        None,
        None,
        format_timestamp(now_ms),
        Custom {
            name: Custom::PR_UNCHANGED.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
        },
    )
}

/// Runs the flow for one finished run and returns the events to send up: one `pr_opened` per
/// pull request opened now, then one `pr_failed` per repo whose flow failed, then one
/// `pr_unchanged` per repo with nothing to review, then one `instruction_change_held` per repo
/// with an AGENTS.md or CLAUDE.md change nobody approved.
#[allow(clippy::too_many_arguments)]
pub fn settle(
    root: &Path,
    meta: &Path,
    plan: &[RepoPlan],
    task: &TaskRef,
    git: &impl Git,
    api: &impl GithubApi,
    approvals: &Path,
    now_ms: u64,
) -> Vec<Envelope> {
    let published = publish(root, meta, plan, task, git, api, approvals);
    for repo in &published.repos {
        tracing::info!(repo = %repo.plan.repo, outcome = ?repo.outcome, "pull request flow");
    }
    let task_id = task.task_id.as_deref();
    published
        .opened()
        .map(|(plan, pull)| pr_opened_event(&task.thread_id, task_id, plan, pull, now_ms))
        .chain(
            published.failed().map(|(plan, reason)| {
                pr_failed_event(&task.thread_id, task_id, plan, reason, now_ms)
            }),
        )
        .chain(
            published
                .unchanged()
                .map(|plan| pr_unchanged_event(&task.thread_id, task_id, plan, now_ms)),
        )
        .chain(
            published
                .repos
                .iter()
                .filter(|r| !r.held.is_empty())
                .map(|r| held_event(&task.thread_id, task_id, &r.plan, &r.held, now_ms)),
        )
        .collect()
}

/// `instruction_change_held` (thread-scoped, M4-014e): AGENTS.md or CLAUDE.md changed with no
/// yes from the person: `left_out` stayed out of the commit, `committed` the agent committed
/// itself and went up with a note in the pull request.
pub fn held_event(
    thread_id: &str,
    task_id: Option<&str>,
    plan: &RepoPlan,
    held: &sidecar::repo::pr::Held,
    now_ms: u64,
) -> Envelope {
    let value = json!({
        "task_id": task_id,
        "repo": plan.repo,
        "left_out": held.left_out,
        "committed": held.committed,
    });
    Envelope::new(
        thread_id,
        None,
        None,
        format_timestamp(now_ms),
        Custom {
            name: Custom::INSTRUCTION_CHANGE_HELD.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
        },
    )
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The first line of what each task asked, by task id, until its run finishes (Dec 29): a pull
/// request of a private repo may take its title from it.
static ASKS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// At most this many asks are kept (old ones go first).
const ASKS_KEPT: usize = 64;

/// Keeps the first line of a `prompt` or `dispatch`'s text, by its task id.
pub fn remember_ask(command: &protocol::tunnel::Command) {
    use protocol::tunnel::{Command, ContentPart};
    let (task_id, parts) = match command {
        Command::Prompt { task_id, parts, .. } | Command::Dispatch { task_id, parts, .. } => {
            (task_id, parts)
        }
        _ => return,
    };
    // The person's own words: never a note the hub added (`NOTE_MARK`). The runner's own notes
    // go in after this is read (`server::session`).
    let Some(line) = parts.iter().find_map(|part| match part {
        ContentPart::Text { text } if !ContentPart::is_note(text) => text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned),
        _ => None,
    }) else {
        return;
    };
    let mut asks = ASKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    asks.retain(|(t, _)| t != task_id);
    asks.push((task_id.clone(), line));
    if asks.len() > ASKS_KEPT {
        asks.remove(0);
    }
}

fn take_ask(task_id: &str) -> Option<String> {
    let mut asks = ASKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = asks.iter().position(|(t, _)| t == task_id)?;
    Some(asks.remove(at).1)
}

/// Where the delegated child threads are recorded under `meta`: one empty file per thread.
const CHILDREN_DIR: &str = "children";

/// Records `thread_id` as a delegated child (its `dispatch` named a parent), so its runs never
/// start the pull request flow: the parent's task pushes the workspace when it ends (Dec 29).
/// Kept under `meta`, so it outlives a restart or a sleep.
pub fn mark_child(meta: &Path, thread_id: &str) {
    if !protocol::turn_event::is_valid_id(thread_id) {
        return;
    }
    let dir = meta.join(CHILDREN_DIR);
    if let Err(error) =
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(thread_id), b""))
    {
        tracing::warn!(%error, %thread_id, "could not record a delegated child thread");
    }
}

/// Whether `thread_id` was recorded by [`mark_child`].
pub fn is_child(meta: &Path, thread_id: &str) -> bool {
    protocol::turn_event::is_valid_id(thread_id) && meta.join(CHILDREN_DIR).join(thread_id).exists()
}

/// Sets the flow up on `sink` when the environment has a repo plan (`SM_REPOS`). `root` is the
/// workspace the repos are cloned under, `meta` where `prs.json` goes. Does nothing without a
/// plan.
pub fn install(sink: &TunnelSink, root: PathBuf, meta: PathBuf, run_as: Option<String>) {
    let plan = match sidecar::repo::plan_from_env(|name| std::env::var(name).ok()) {
        Some(Ok(plan)) if !plan.is_empty() => plan,
        Some(Err(error)) => {
            tracing::warn!(%error, "no pull requests: the repo plan does not parse");
            return;
        }
        _ => return,
    };
    let ca = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    let one_at_a_time = Arc::new(Mutex::new(()));
    let up = sink.clone();
    sink.on_run_finished(Arc::new(move |thread_id: &str, task_id: Option<&str>, answer: Option<&str>| {
        if is_child(&meta, thread_id) {
            tracing::info!(%thread_id, "a delegated child's run: its parent's task opens the pull request");
            return;
        }
        let task = TaskRef {
            thread_id: thread_id.to_owned(),
            task_id: task_id.map(str::to_owned),
            title: None,
            ask: task_id.and_then(take_ask),
            answer: answer.map(str::to_owned),
        };
        // On the branch the task brought, if the workspace was there before it (M7-020).
        let plan = sidecar::repo::planned(&meta, plan.clone());
        let (root, meta, ca) = (root.clone(), meta.clone(), ca.clone());
        let (run_as, lock, up) = (run_as.clone(), Arc::clone(&one_at_a_time), up.clone());
        let started = std::thread::Builder::new()
            .name("pull-requests".to_owned())
            .spawn(move || {
                let _one = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let api = match GithubIssues::new(ca.as_deref()) {
                    Ok(api) => api,
                    Err(error) => {
                        tracing::warn!(%error, "no pull requests: no GitHub client");
                        return;
                    }
                };
                let git = CommandGit { run_as };
                let approvals = Path::new(sidecar::repo::instructions::APPROVALS_FILE);
                let events = settle(&root, &meta, &plan, &task, &git, &api, approvals, unix_ms());
                if !events.is_empty()
                    && let Err(error) = up.send_events(&events)
                {
                    tracing::warn!(%error, "could not tell the hub of the pull requests");
                }
            });
        if let Err(error) = started {
            tracing::warn!(%error, "could not start the pull request flow");
        }
    }));
}

#[cfg(test)]
mod ask_tests {
    use super::*;
    use protocol::tunnel::{Actor, ActorKind, Command, ContentPart, NOTE_MARK};

    fn prompt(task: &str, texts: &[&str]) -> Command {
        Command::Prompt {
            thread_id: "th_1".into(),
            task_id: task.into(),
            message_id: "msg_1".into(),
            parts: texts
                .iter()
                .map(|t| ContentPart::Text {
                    text: (*t).to_owned(),
                })
                .collect(),
            author: Actor {
                kind: ActorKind::User,
                id: "usr_1".into(),
                name: None,
                device_id: None,
            },
            fleet_token: None,
        }
    }

    #[test]
    fn a_message_that_starts_with_a_bracket_is_still_the_persons() {
        remember_ask(&prompt(
            "tk_b1",
            &["[urgent] fix the login\nand the logout"],
        ));
        assert_eq!(take_ask("tk_b1").as_deref(), Some("[urgent] fix the login"));
    }

    #[test]
    fn a_note_in_front_is_never_the_ask() {
        let earlier = format!("{NOTE_MARK}this workspace lost its record]\nThe person: hi");
        let context = format!("{NOTE_MARK}shared context]\nAgreed so far on x");
        remember_ask(&prompt("tk_b2", &[&earlier, "now add bubble sort"]));
        assert_eq!(take_ask("tk_b2").as_deref(), Some("now add bubble sort"));
        remember_ask(&prompt("tk_b3", &[&context, "Fix it"]));
        assert_eq!(take_ask("tk_b3").as_deref(), Some("Fix it"));
        // Only notes: no ask at all.
        remember_ask(&prompt("tk_b4", &[&context]));
        assert_eq!(take_ask("tk_b4"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::turn_event::Event;
    use sidecar::repo::pr::NewPull;
    use std::cell::RefCell;

    /// A clone with one changed file on its work branch, as git would answer for it.
    struct ChangedGit;

    impl Git for ChangedGit {
        fn run(&self, _args: &[String]) -> Result<(), String> {
            Ok(())
        }

        fn read(&self, args: &[String]) -> Result<String, String> {
            Ok(match args.get(2).map(String::as_str) {
                Some("rev-parse") if args.last().is_some_and(|a| a == "HEAD") => {
                    "sm/fix\n".to_owned()
                }
                Some("rev-parse") => "origin/main\n".to_owned(),
                Some("status") => " M a.rs\n".to_owned(),
                _ => "1\n".to_owned(),
            })
        }
    }

    #[derive(Default)]
    struct Github {
        created: RefCell<u64>,
    }

    impl GithubApi for Github {
        fn default_branch(&self, _repo: &str) -> Result<String, String> {
            Ok("main".to_owned())
        }
        fn open_pull(&self, _repo: &str, _head: &str) -> Result<Option<PullRequest>, String> {
            Ok(None)
        }
        fn create_pull(&self, repo: &str, _pull: &NewPull<'_>) -> Result<PullRequest, String> {
            *self.created.borrow_mut() += 1;
            let number = 40 + *self.created.borrow();
            Ok(PullRequest {
                number,
                url: format!("https://github.com/{repo}/pull/{number}"),
                draft: true,
            })
        }
        fn set_body(&self, _repo: &str, _number: u64, _body: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_delegated_child_that_ends_first_leaves_the_pull_request_to_its_parent() {
        // Dec 29: the child shares its parent's workspace. Its run ending first must not push
        // the parent's unfinished work or open the pull request on the child's thread.
        let meta = tempfile::TempDir::new().unwrap();
        mark_child(meta.path(), "th_child");
        assert!(is_child(meta.path(), "th_child"));
        assert!(!is_child(meta.path(), "th_parent"));
        // A restarted runner over the same state still knows it.
        assert!(is_child(meta.path(), "th_child"));
        // Not an id: never a path.
        mark_child(meta.path(), "../x");
        assert!(!is_child(meta.path(), "../x"));
        assert!(!meta.path().parent().unwrap().join("x").exists());
    }

    #[test]
    fn each_new_pull_request_becomes_one_thread_scoped_pr_opened_event() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("w");
        for name in ["api", "web"] {
            std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
        }
        let plan: Vec<RepoPlan> = ["acme/api", "acme/web"]
            .iter()
            .map(|repo| RepoPlan {
                repo: (*repo).to_owned(),
                branch: None,
                issue: None,
                dir: repo.trim_start_matches("acme/").to_owned(),
                work_branch: "sm/fix".to_owned(),
                brief: None,
            })
            .collect();
        let task = TaskRef {
            thread_id: "th_1".to_owned(),
            task_id: Some("tk_1".to_owned()),
            title: None,
            ..TaskRef::default()
        };
        let events = settle(
            &root,
            &dir.path().join("meta"),
            &plan,
            &task,
            &ChangedGit,
            &Github::default(),
            &dir.path().join("approvals"),
            1_800_000_000_000,
        );
        assert_eq!(events.len(), 2);
        let value = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(value["thread_id"], "th_1");
        assert_eq!(value["task_id"], serde_json::Value::Null);
        assert_eq!(value["run_id"], serde_json::Value::Null);
        assert_eq!(value["event"]["type"], "Custom");
        assert_eq!(value["event"]["name"], "pr_opened");
        assert_eq!(
            value["event"]["value"],
            json!({"task_id": "tk_1", "repo": "acme/api", "number": 41,
                   "url": "https://github.com/acme/api/pull/41", "draft": true})
        );
        let back: Envelope = serde_json::from_value(value).unwrap();
        assert!(matches!(back.event, Event::Custom(_)));
        assert!(dir.path().join("meta/prs.json").exists());
    }
    /// GitHub refusing every new pull request, with a token and a credentialed URL in its error
    /// (as a careless proxy might put them there).
    struct RefusingGithub;

    impl GithubApi for RefusingGithub {
        fn default_branch(&self, _repo: &str) -> Result<String, String> {
            Ok("main".to_owned())
        }
        fn open_pull(&self, _repo: &str, _head: &str) -> Result<Option<PullRequest>, String> {
            Ok(None)
        }
        fn create_pull(&self, repo: &str, _pull: &NewPull<'_>) -> Result<PullRequest, String> {
            Err(format!(
                "GitHub answered 422 for https://x:{}@api.github.com/repos/{repo}/pulls\nbody: details",
                format_args!("gh{}{}", "p_", "FAKE".repeat(9))
            ))
        }
        fn set_body(&self, _repo: &str, _number: u64, _body: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_repo_whose_pull_request_failed_becomes_one_pr_failed_event_with_a_scrubbed_reason() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("w");
        std::fs::create_dir_all(root.join("api").join(".git")).unwrap();
        let plan = vec![RepoPlan {
            repo: "acme/api".to_owned(),
            branch: None,
            issue: None,
            dir: "api".to_owned(),
            work_branch: "sm/fix".to_owned(),
            brief: None,
        }];
        let task = TaskRef {
            thread_id: "th_1".to_owned(),
            task_id: Some("tk_1".to_owned()),
            title: None,
            ..TaskRef::default()
        };
        let events = settle(
            &root,
            &dir.path().join("meta"),
            &plan,
            &task,
            &ChangedGit,
            &RefusingGithub,
            &dir.path().join("approvals"),
            1_800_000_000_000,
        );
        assert_eq!(events.len(), 1);
        let value = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(value["thread_id"], "th_1");
        assert_eq!(value["task_id"], serde_json::Value::Null);
        assert_eq!(value["run_id"], serde_json::Value::Null);
        assert_eq!(value["event"]["type"], "Custom");
        assert_eq!(value["event"]["name"], "pr_failed");
        assert_eq!(
            value["event"]["value"],
            json!({"task_id": "tk_1", "repo": "acme/api", "branch": "sm/fix",
                   "reason": "GitHub answered 422 for [redacted]", "code": null})
        );
        let text = value.to_string();
        assert!(
            !text.contains("ghp_") && !text.contains("FAKEFAKE"),
            "{text}"
        );
        assert!(!text.contains("body: details"), "{text}");
        let back: Envelope = serde_json::from_value(value).unwrap();
        assert!(matches!(back.event, Event::Custom(_)));
    }

    /// A clone on its work branch with a clean tree and nothing ahead of its base.
    struct UnchangedGit;

    impl Git for UnchangedGit {
        fn run(&self, _args: &[String]) -> Result<(), String> {
            Ok(())
        }

        fn read(&self, args: &[String]) -> Result<String, String> {
            Ok(match args.get(2).map(String::as_str) {
                Some("rev-parse") if args.last().is_some_and(|a| a == "HEAD") => {
                    "sm/fix\n".to_owned()
                }
                Some("rev-parse") => "origin/main\n".to_owned(),
                Some("status") => String::new(),
                _ => "0\n".to_owned(),
            })
        }
    }

    #[test]
    fn a_repo_with_nothing_to_review_becomes_one_pr_unchanged_event() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("w");
        std::fs::create_dir_all(root.join("api").join(".git")).unwrap();
        let plan = vec![RepoPlan {
            repo: "acme/api".to_owned(),
            branch: None,
            issue: None,
            dir: "api".to_owned(),
            work_branch: "sm/fix".to_owned(),
            brief: None,
        }];
        let task = TaskRef {
            thread_id: "th_1".to_owned(),
            task_id: Some("tk_1".to_owned()),
            title: None,
            ..TaskRef::default()
        };
        let github = Github::default();
        let events = settle(
            &root,
            &dir.path().join("meta"),
            &plan,
            &task,
            &UnchangedGit,
            &github,
            &dir.path().join("approvals"),
            1_800_000_000_000,
        );
        assert_eq!(*github.created.borrow(), 0);
        assert_eq!(events.len(), 1);
        let value = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(value["event"]["type"], "Custom");
        assert_eq!(value["event"]["name"], "pr_unchanged");
        assert_eq!(
            value["event"]["value"],
            json!({"task_id": "tk_1", "repo": "acme/api"})
        );
    }

    /// Dec 27: GitHub refused a push that added a CI file, and the page showed only the cut
    /// "failed to push some refs to 'https://github.com". Git's refusal line is kept, and the
    /// event says plainly why, with a code the page explains.
    #[test]
    fn a_push_refused_for_a_ci_file_says_so_plainly() {
        let stderr = "To https://github.com/acme/api.git\n ! [remote rejected] sm/fix -> sm/fix \
(refusing to allow a GitHub App to create or update workflow `.github/workflows/ci.yml` without \
`workflows` permission)\nerror: failed to push some refs to 'https://github.com/acme/api.git'\n";
        let line = sidecar::repo::git_failure_line(stderr);
        assert!(line.contains("[remote rejected]"), "{line}");
        let plan = RepoPlan {
            repo: "acme/api".to_owned(),
            branch: None,
            issue: None,
            dir: "api".to_owned(),
            work_branch: "sm/fix".to_owned(),
            brief: None,
        };
        let value =
            serde_json::to_value(pr_failed_event("th_1", Some("tk_1"), &plan, line, 0)).unwrap();
        let event = &value["event"]["value"];
        assert_eq!(event["code"], "ci_files");
        assert_eq!(event["branch"], "sm/fix");
        assert_eq!(event["reason"], sidecar::repo::pr::WORKFLOW_REFUSAL_REASON);
        // Any other push failure still ends on its last line.
        assert_eq!(
            sidecar::repo::git_failure_line("fatal: one\nerror: two\n"),
            "error: two"
        );
    }
}
