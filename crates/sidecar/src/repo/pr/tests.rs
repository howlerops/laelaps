//! M6-001: the runner's pull request flow, with a fake git (one state per clone) and a fake
//! GitHub.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::*;

/// One clone as the fake git sees it.
#[derive(Debug, Clone)]
struct Clone {
    branch: String,
    dirty: bool,
    /// Commits ahead of the base.
    ahead: u64,
    /// Commits on no `origin` ref.
    unpushed: u64,
    origin_head: Option<String>,
    /// What `git status --porcelain` prints when dirty (else one changed file and one new).
    status: Option<String>,
    /// What `git diff --name-only <base>...HEAD` prints.
    history: String,
    /// What `git diff --name-only <base> HEAD` prints: the files that differ from the base.
    differs: String,
    /// `git fetch` of the base fails, as does that compare when `compare_fails`.
    fetch_fails: bool,
    compare_fails: bool,
    /// The work branch is on `origin` (false: a fork's, before its first push).
    on_origin: bool,
}

impl Default for Clone {
    fn default() -> Self {
        Self {
            branch: "sm/fix-login".to_owned(),
            dirty: false,
            ahead: 0,
            unpushed: 0,
            origin_head: Some("origin/main".to_owned()),
            status: None,
            history: String::new(),
            differs: "src/lib.rs\n".to_owned(),
            fetch_fails: false,
            compare_fails: false,
            on_origin: true,
        }
    }
}

#[derive(Default)]
struct FakeGit {
    clones: RefCell<HashMap<PathBuf, Clone>>,
    calls: RefCell<Vec<Vec<String>>>,
    /// Pushes of a directory whose path contains one of these fail.
    fail_push: Vec<String>,
}

impl FakeGit {
    fn with(self, dest: &Path, clone: Clone) -> Self {
        std::fs::create_dir_all(dest.join(".git")).unwrap();
        self.clones.borrow_mut().insert(dest.to_owned(), clone);
        self
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }

    fn calls_for(&self, verb: &str) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|args| args.iter().any(|a| a == verb))
            .collect()
    }

    fn dispatch(&self, args: &[String]) -> Result<String, String> {
        self.calls.borrow_mut().push(args.to_vec());
        assert_eq!(args[0], "-C", "every call names its clone: {args:?}");
        let dest = PathBuf::from(&args[1]);
        let mut clones = self.clones.borrow_mut();
        let clone = clones
            .get_mut(&dest)
            .ok_or_else(|| "fatal: not a git repository".to_owned())?;
        let rest: Vec<&str> = args[2..].iter().map(String::as_str).collect();
        let verb = rest
            .iter()
            .position(|a| !a.starts_with('-') && !a.contains('='))
            .map(|i| rest[i])
            .unwrap_or_default();
        match verb {
            "rev-parse" if rest.last() == Some(&"HEAD") => Ok(format!("{}\n", clone.branch)),
            "rev-parse" if rest.last().is_some_and(|a| a.starts_with("HEAD:")) => {
                Ok("1111111111111111111111111111111111111111\n".to_owned())
            }
            "rev-parse" if rest.contains(&"--verify") => clone
                .on_origin
                .then(String::new)
                .ok_or_else(|| "git failed".to_owned()),
            "rev-parse" => clone
                .origin_head
                .clone()
                .map(|h| format!("{h}\n"))
                .ok_or_else(|| "fatal: ambiguous argument 'origin/HEAD'".to_owned()),
            "status" => Ok(if clone.dirty {
                clone
                    .status
                    .clone()
                    .unwrap_or_else(|| " M src/lib.rs\n?? notes.md\n".to_owned())
            } else {
                String::new()
            }),
            "add" | "reset" => Ok(String::new()),
            "diff" if rest.iter().any(|a| a.contains("...")) => Ok(clone.history.clone()),
            "diff" if clone.compare_fails => Err("fatal: bad revision".to_owned()),
            "diff" => Ok(clone.differs.clone()),
            "fetch" if clone.fetch_fails => Err("fatal: unable to access the remote".to_owned()),
            "fetch" => Ok(String::new()),
            "commit" => {
                clone.dirty = false;
                clone.ahead += 1;
                clone.unpushed += 1;
                Ok(String::new())
            }
            "rev-list" if rest.contains(&"--remotes=origin") => Ok(format!("{}\n", clone.unpushed)),
            "rev-list" => Ok(format!("{}\n", clone.ahead)),
            "push" => {
                if self
                    .fail_push
                    .iter()
                    .any(|f| dest.display().to_string().contains(f.as_str()))
                {
                    return Err("fatal: unable to access the remote".to_owned());
                }
                clone.unpushed = 0;
                Ok(String::new())
            }
            other => panic!("unexpected git call {other}: {args:?}"),
        }
    }
}

impl Git for FakeGit {
    fn run(&self, args: &[String]) -> Result<(), String> {
        self.dispatch(args).map(drop)
    }

    fn read(&self, args: &[String]) -> Result<String, String> {
        self.dispatch(args)
    }
}

/// A created pull request: repo, title, head, base, body.
type Created = (String, String, String, String, String);

#[derive(Default)]
struct FakeGithub {
    /// Open pull requests by repo.
    open: RefCell<HashMap<String, PullRequest>>,
    created: RefCell<Vec<Created>>,
    bodies: RefCell<Vec<(String, u64, String)>>,
    asked_open: RefCell<Vec<(String, String)>>,
    fail_create: Vec<String>,
    next: RefCell<u64>,
}

impl FakeGithub {
    fn with_open(self, repo: &str, number: u64) -> Self {
        self.open
            .borrow_mut()
            .insert(repo.to_owned(), pull(repo, number));
        self
    }
}

fn pull(repo: &str, number: u64) -> PullRequest {
    PullRequest {
        number,
        url: format!("https://github.com/{repo}/pull/{number}"),
        draft: true,
    }
}

impl GithubApi for FakeGithub {
    fn default_branch(&self, _repo: &str) -> Result<String, String> {
        Ok("trunk".to_owned())
    }

    fn open_pull(&self, repo: &str, head: &str) -> Result<Option<PullRequest>, String> {
        self.asked_open
            .borrow_mut()
            .push((repo.to_owned(), head.to_owned()));
        Ok(self.open.borrow().get(repo).cloned())
    }

    fn create_pull(&self, repo: &str, new: &NewPull<'_>) -> Result<PullRequest, String> {
        if self.fail_create.iter().any(|r| r == repo) {
            return Err("GitHub answered 422 Unprocessable Entity".to_owned());
        }
        self.created.borrow_mut().push((
            repo.to_owned(),
            new.title.to_owned(),
            new.head.to_owned(),
            new.base.to_owned(),
            new.body.to_owned(),
        ));
        let mut next = self.next.borrow_mut();
        *next += 1;
        let created = pull(repo, 100 + *next);
        self.open
            .borrow_mut()
            .insert(repo.to_owned(), created.clone());
        Ok(created)
    }

    fn set_body(&self, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.bodies
            .borrow_mut()
            .push((repo.to_owned(), number, body.to_owned()));
        Ok(())
    }
}

fn entry(repo: &str, dir: &str) -> RepoPlan {
    RepoPlan {
        repo: repo.to_owned(),
        branch: None,
        issue: None,
        dir: dir.to_owned(),
        work_branch: "sm/fix-login".to_owned(),
        brief: None,
    }
}

fn task() -> TaskRef {
    TaskRef {
        thread_id: "th_1".to_owned(),
        task_id: Some("tk_1".to_owned()),
        ..TaskRef::default()
    }
}

fn fake_token() -> String {
    format!("gh{}{}", "p_", "FAKE".repeat(9))
}

struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    meta: PathBuf,
}

fn setup() -> Setup {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path().join("workspace");
    let meta = dir.path().join("state/repos");
    std::fs::create_dir_all(&root).unwrap();
    Setup {
        root,
        meta,
        _dir: dir,
    }
}

fn dirty() -> Clone {
    Clone {
        dirty: true,
        ..Clone::default()
    }
}

#[test]
fn only_changed_repos_get_a_draft_pull_request() {
    let s = setup();
    let plan = vec![entry("acme/api", "api"), entry("acme/web", "web")];
    let git = FakeGit::default()
        .with(&s.root.join("api"), dirty())
        .with(&s.root.join("web"), Clone::default());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );

    assert_eq!(
        published.repos[0].outcome,
        PrOutcome::Opened(pull("acme/api", 101))
    );
    assert_eq!(published.repos[1].outcome, PrOutcome::Unchanged);
    let created = github.created.borrow();
    assert_eq!(created.len(), 1, "one pull request, for the changed repo");
    let (repo, title, head, base, body) = &created[0];
    assert_eq!(repo, "acme/api");
    // No answer and no title: which files changed (Jan 1), never the branch or an id (Dec 29).
    assert_eq!(title, "Change src/lib.rs, add notes.md");
    assert_eq!(head, "sm/fix-login");
    assert_eq!(base, "main", "the clone's default branch");
    assert!(
        body.contains("opened by Laelaps") && !body.contains("tk_1") && !body.contains("th_1"),
        "{body}"
    );
    // The changed repo was committed as the agent and pushed; the other was not touched.
    let commits = git.calls_for("commit");
    assert_eq!(commits.len(), 1);
    assert!(commits[0].contains(&format!("user.name={AUTHOR_NAME}")));
    assert!(commits[0].contains(&format!("user.email={AUTHOR_EMAIL}")));
    let pushes = git.calls_for("push");
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0], push_args(&s.root.join("api"), "sm/fix-login"));
    assert_eq!(
        published
            .opened()
            .map(|(p, _)| p.repo.as_str())
            .collect::<Vec<_>>(),
        ["acme/api"]
    );
    // Only one pull request: no cross-link bodies.
    assert!(github.bodies.borrow().is_empty());
}

#[test]
fn nothing_changed_means_no_push_and_no_pull_request() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(&s.root.join("api"), Clone::default());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );

    assert_eq!(published.repos[0].outcome, PrOutcome::Unchanged);
    assert!(git.calls_for("push").is_empty());
    assert!(git.calls_for("commit").is_empty());
    assert!(github.created.borrow().is_empty());
    assert!(github.asked_open.borrow().is_empty());
    assert_eq!(published.opened().count(), 0);
}

/// Dec 30 (sorting-visualizer): a branch ahead of the base by commits whose files all equal the
/// base's opens no pull request and pushes nothing.
#[test]
fn commits_that_change_no_file_open_no_pull_request() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let same_files = Clone {
        ahead: 1,
        unpushed: 1,
        differs: String::new(),
        ..Clone::default()
    };
    let git = FakeGit::default().with(&s.root.join("api"), same_files);
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.repos[0].outcome, PrOutcome::Unchanged);
    assert!(git.calls_for("push").is_empty());
    assert!(github.created.borrow().is_empty());
    // The base was fetched fresh right before the compare.
    let calls = git.calls();
    let fetched = calls.iter().position(|c| c.contains(&"fetch".to_owned()));
    let compared = calls
        .iter()
        .position(|c| c.contains(&"diff".to_owned()) && c.contains(&"HEAD".to_owned()));
    assert!(
        matches!((fetched, compared), (Some(f), Some(d)) if f < d),
        "{calls:?}"
    );
}

/// A fetch or a compare that fails proves nothing: the pull request opens as before.
#[test]
fn a_failed_fetch_or_compare_never_counts_as_unchanged() {
    for (fetch_fails, compare_fails) in [(true, false), (false, true)] {
        let s = setup();
        let plan = vec![entry("acme/api", "api")];
        let clone = Clone {
            ahead: 1,
            unpushed: 1,
            differs: String::new(),
            fetch_fails,
            compare_fails,
            ..Clone::default()
        };
        let git = FakeGit::default().with(&s.root.join("api"), clone);
        let github = FakeGithub::default();
        let published = publish(
            &s.root,
            &s.meta,
            &plan,
            &task(),
            &git,
            &github,
            &s.meta.join("approvals"),
        );
        assert!(
            matches!(published.repos[0].outcome, PrOutcome::Opened(_)),
            "fetch fails {fetch_fails}, compare fails {compare_fails}: {:?}",
            published.repos[0].outcome
        );
    }
}

/// M4-013a: a fork's clone holds its source's pushed commits. Alone they are the source's to review;
/// with one of its own, the fork's branch goes up and gets its own pull request.
#[test]
fn a_fork_opens_a_pull_request_only_for_work_of_its_own() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let forked = Clone {
        ahead: 2,
        on_origin: false,
        ..Clone::default()
    };
    let git = FakeGit::default().with(&s.root.join("api"), forked.clone());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.repos[0].outcome, PrOutcome::Unchanged);
    assert!(git.calls_for("push").is_empty());
    assert!(github.asked_open.borrow().is_empty());

    let worked = Clone {
        dirty: true,
        ..forked
    };
    let git = FakeGit::default().with(&s.root.join("api"), worked);
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(matches!(published.repos[0].outcome, PrOutcome::Opened(_)));
    assert_eq!(
        git.calls_for("push"),
        [push_args(&s.root.join("api"), "sm/fix-login")]
    );
}

#[test]
fn a_missing_clone_is_skipped() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default();
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.repos[0].outcome, PrOutcome::Absent);
    assert!(git.calls().is_empty());
}

#[test]
fn an_open_pull_request_means_push_only() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(&s.root.join("api"), dirty());
    let github = FakeGithub::default().with_open("acme/api", 7);
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );

    assert_eq!(
        published.repos[0].outcome,
        PrOutcome::Existing {
            pull: pull("acme/api", 7),
            pushed: true
        }
    );
    assert_eq!(git.calls_for("push").len(), 1);
    assert!(github.created.borrow().is_empty(), "no second pull request");
    assert_eq!(
        github.asked_open.borrow()[0],
        ("acme/api".to_owned(), "acme:sm/fix-login".to_owned())
    );
    assert_eq!(
        published.opened().count(),
        0,
        "the hub hears only of new ones"
    );
}

#[test]
fn already_pushed_commits_are_not_pushed_again() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let pushed = Clone {
        ahead: 2,
        unpushed: 0,
        ..Clone::default()
    };
    let git = FakeGit::default().with(&s.root.join("api"), pushed);
    let github = FakeGithub::default().with_open("acme/api", 7);
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(
        published.repos[0].outcome,
        PrOutcome::Existing {
            pull: pull("acme/api", 7),
            pushed: false
        }
    );
    assert!(git.calls_for("push").is_empty());
}

#[test]
fn pull_requests_of_one_task_link_each_other_and_the_task() {
    let s = setup();
    let plan = vec![
        entry("acme/api", "api"),
        entry("acme/web", "web"),
        entry("acme/docs", "docs"),
    ];
    let git = FakeGit::default()
        .with(&s.root.join("api"), dirty())
        .with(&s.root.join("web"), dirty())
        .with(&s.root.join("docs"), Clone::default());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.opened().count(), 2);

    let bodies = github.bodies.borrow();
    assert_eq!(bodies.len(), 2, "each pull request's body set once");
    let (repo, number, body) = &bodies[0];
    assert_eq!((repo.as_str(), *number), ("acme/api", 101));
    assert!(body.contains("opened by Laelaps"), "{body}");
    assert!(
        body.contains("acme/web#102: https://github.com/acme/web/pull/102"),
        "{body}"
    );
    assert!(
        !body.contains("acme/api#"),
        "a body does not link itself: {body}"
    );
    let (repo, number, body) = &bodies[1];
    assert_eq!((repo.as_str(), *number), ("acme/web", 102));
    assert!(
        body.contains("acme/api#101: https://github.com/acme/api/pull/101"),
        "{body}"
    );
    assert!(
        !body.contains("acme/docs"),
        "the unchanged repo has none: {body}"
    );
}

#[test]
fn a_new_pull_request_links_one_opened_by_an_earlier_run() {
    let s = setup();
    let plan = vec![entry("acme/api", "api"), entry("acme/web", "web")];
    let earlier = Clone {
        ahead: 1,
        ..Clone::default()
    };
    let git = FakeGit::default()
        .with(&s.root.join("api"), earlier)
        .with(&s.root.join("web"), dirty());
    let github = FakeGithub::default().with_open("acme/api", 7);
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.opened().count(), 1);
    let bodies = github.bodies.borrow();
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].2.contains("acme/web#101"));
    assert!(bodies[1].2.contains("acme/api#7"));
}

#[test]
fn later_runs_that_open_nothing_do_not_rewrite_bodies() {
    let s = setup();
    let plan = vec![entry("acme/api", "api"), entry("acme/web", "web")];
    let git = FakeGit::default()
        .with(&s.root.join("api"), dirty())
        .with(&s.root.join("web"), dirty());
    let github = FakeGithub::default()
        .with_open("acme/api", 7)
        .with_open("acme/web", 8);
    publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(github.bodies.borrow().is_empty());
}

#[test]
fn no_token_in_any_git_argument_or_api_call() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(&s.root.join("api"), dirty());
    let github = FakeGithub::default();
    publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    let push = &git.calls_for("push")[0];
    assert!(push.contains(&"credential.helper=".to_owned()));
    assert!(
        push.contains(&"origin".to_owned()),
        "the remote by name: {push:?}"
    );
    for args in git.calls() {
        for arg in &args {
            assert!(!arg.contains(&fake_token()), "{args:?}");
            assert!(
                !arg.contains('@') || arg.starts_with("user.email="),
                "{args:?}"
            );
            assert!(!arg.contains("://"), "no URL in git arguments: {args:?}");
            assert_ne!(arg, "--force");
            assert_ne!(arg, "-f");
        }
    }
    for (_, title, head, base, body) in github.created.borrow().iter() {
        for text in [title, head, base, body] {
            assert!(!text.contains(&fake_token()));
        }
    }
}

#[test]
fn one_repo_failing_does_not_stop_the_others() {
    let s = setup();
    let plan = vec![
        entry("acme/api", "api"),
        entry("acme/web", "web"),
        entry("acme/cli", "cli"),
    ];
    let git = FakeGit {
        fail_push: vec!["/api".to_owned()],
        ..FakeGit::default()
    }
    .with(&s.root.join("api"), dirty())
    .with(&s.root.join("web"), dirty())
    .with(&s.root.join("cli"), dirty());
    let github = FakeGithub {
        fail_create: vec!["acme/cli".to_owned()],
        ..FakeGithub::default()
    };
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(
        matches!(&published.repos[0].outcome, PrOutcome::Failed(r) if r.contains("unable to access"))
    );
    assert_eq!(
        published.repos[1].outcome,
        PrOutcome::Opened(pull("acme/web", 101))
    );
    assert!(matches!(&published.repos[2].outcome, PrOutcome::Failed(r) if r.contains("422")));
}

#[test]
fn a_clone_off_its_work_branch_is_not_pushed() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let elsewhere = Clone {
        branch: "main".to_owned(),
        dirty: true,
        ..Clone::default()
    };
    let git = FakeGit::default().with(&s.root.join("api"), elsewhere);
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(
        matches!(&published.repos[0].outcome, PrOutcome::Failed(r) if r.contains("not its work branch"))
    );
    assert!(git.calls_for("commit").is_empty());
    assert!(git.calls_for("push").is_empty());
}

#[test]
fn the_base_is_the_chosen_branch_else_the_default() {
    let s = setup();
    let mut chosen = entry("acme/api", "api");
    chosen.branch = Some("release/2".to_owned());
    let plan = vec![chosen, entry("acme/web", "web")];
    let no_origin_head = Clone {
        dirty: true,
        origin_head: None,
        ..Clone::default()
    };
    let git = FakeGit::default()
        .with(&s.root.join("api"), dirty())
        .with(&s.root.join("web"), no_origin_head);
    let github = FakeGithub::default();
    publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    let created = github.created.borrow();
    assert_eq!(created[0].3, "release/2");
    assert_eq!(
        created[1].3, "trunk",
        "GitHub's default when the clone has none"
    );
    let ahead: Vec<Vec<String>> = git
        .calls_for("rev-list")
        .into_iter()
        .filter(|a| !a.contains(&"--remotes=origin".to_owned()))
        .collect();
    assert!(ahead[0].contains(&"origin/release/2".to_owned()));
}

#[test]
fn the_task_title_names_the_commit_and_pull_request() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(&s.root.join("api"), dirty());
    let github = FakeGithub::default();
    let titled = TaskRef {
        title: Some("Fix the login redirect\nmore".to_owned()),
        ..task()
    };
    publish(
        &s.root,
        &s.meta,
        &plan,
        &titled,
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(github.created.borrow()[0].1, "Fix the login redirect");
    let commit = &git.calls_for("commit")[0];
    assert_eq!(commit.last().unwrap(), "Fix the login redirect");
}

#[test]
fn prs_json_records_each_repo() {
    let s = setup();
    let plan = vec![
        entry("acme/api", "api"),
        entry("acme/web", "web"),
        entry("acme/gone", "gone"),
    ];
    let git = FakeGit {
        fail_push: vec!["/web".to_owned()],
        ..FakeGit::default()
    }
    .with(&s.root.join("api"), dirty())
    .with(&s.root.join("web"), dirty());
    let github = FakeGithub::default();
    publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );

    let text = std::fs::read_to_string(s.meta.join(PRS_FILE)).unwrap();
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["task_id"], "tk_1");
    assert_eq!(report["thread_id"], "th_1");
    let repos = report["repos"].as_array().unwrap();
    assert_eq!(repos[0]["repo"], "acme/api");
    assert_eq!(repos[0]["status"], "opened");
    assert_eq!(repos[0]["number"], 101);
    assert_eq!(repos[0]["url"], "https://github.com/acme/api/pull/101");
    assert_eq!(repos[0]["state"], "draft");
    assert_eq!(repos[1]["status"], "failed");
    assert!(repos[1]["reason"].as_str().unwrap().contains("remote"));
    assert_eq!(repos[2]["status"], "absent");
    assert!(!text.contains(&fake_token()));
}

#[test]
fn a_bad_plan_entry_is_refused_before_git_runs() {
    let s = setup();
    let mut bad = entry("acme/api", "api");
    bad.work_branch = "--upload-pack=x".to_owned();
    let git = FakeGit::default().with(&s.root.join("api"), dirty());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &[bad],
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(matches!(&published.repos[0].outcome, PrOutcome::Failed(_)));
    assert!(git.calls().is_empty());
}

#[test]
fn failed_repos_are_listed_with_their_reason() {
    let s = setup();
    let plan = vec![entry("acme/api", "api"), entry("acme/web", "web")];
    let git = FakeGit {
        fail_push: vec!["/api".to_owned()],
        ..FakeGit::default()
    }
    .with(&s.root.join("api"), dirty())
    .with(&s.root.join("web"), dirty());
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    let failed: Vec<(&str, &str)> = published
        .failed()
        .map(|(plan, reason)| (plan.repo.as_str(), reason))
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, "acme/api");
    assert!(failed[0].1.contains("unable to access"), "{failed:?}");
    assert_eq!(published.opened().count(), 1);
}

#[test]
fn a_failure_reason_is_one_bounded_line_with_no_credential_or_url_path() {
    let token = fake_token();
    let reason = failure_reason(&format!(
        "fatal: unable to access 'https://x-access-token:{token}@github.com/acme/api.git/': 403\n\
         second line of stderr\nthird"
    ));
    assert!(!reason.contains(&token), "{reason}");
    for marker in ["ghp_", "x-access-token", "@github.com", ".git/"] {
        assert!(!reason.contains(marker), "{marker}: {reason}");
    }
    assert!(!reason.contains("second line"), "{reason}");
    assert!(!reason.contains("acme/api"), "{reason}");
    assert!(reason.starts_with("fatal: unable to access"), "{reason}");

    let reason = failure_reason(
        "GitHub could not be reached: error sending request for url \
         (https://user:pw@api.github.com/repos/acme/api/pulls?access_token=abc)",
    );
    assert_eq!(
        reason,
        "GitHub could not be reached: error sending request for url (https://api.github.com"
    );

    for secret in [
        token.clone(),
        format!("github_pat_{}", "A1".repeat(20)),
        format!("sk-ant-api03-{}", "b2".repeat(20)),
        "smm_machinecredential".to_owned(),
        "0123456789abcdef0123456789abcdef01234567".to_owned(),
    ] {
        let reason = failure_reason(&format!("push refused: token={secret} rejected"));
        assert!(!reason.contains(&secret), "{reason}");
        assert!(reason.contains("[redacted]"), "{reason}");
    }

    let reason = failure_reason(&"word ".repeat(200));
    assert!(
        reason.chars().count() <= FAILURE_REASON_MAX_CHARS + 1,
        "{reason}"
    );
    assert_eq!(failure_reason("  \n\n"), "the pull request flow failed");
    assert_eq!(
        failure_reason("GitHub answered 422 Unprocessable Entity"),
        "GitHub answered 422 Unprocessable Entity"
    );
}

#[test]
fn an_instruction_file_with_no_yes_stays_out_of_the_commit_and_one_with_a_yes_goes_in() {
    // M4-014e: AGENTS.md changed without the person's yes is unstaged before the commit and
    // reported; CLAUDE.md, which the person allowed, is committed with the rest.
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let dest = s.root.join("api");
    let approvals = s.meta.join("approvals");
    // The yes covered what CLAUDE.md holds now; AGENTS.md was changed with no yes.
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("CLAUDE.md"), "rules\n").unwrap();
    std::fs::write(dest.join("AGENTS.md"), "other\n").unwrap();
    let blob = crate::repo::instructions::blob_id(b"rules\n");
    crate::repo::instructions::record(&approvals, &dest.join("CLAUDE.md"), &blob).unwrap();
    let git = FakeGit::default().with(
        &dest,
        Clone {
            dirty: true,
            status: Some(" M src/lib.rs\n M AGENTS.md\n?? CLAUDE.md\n".to_owned()),
            ..Clone::default()
        },
    );
    let github = FakeGithub::default();
    let published = publish(&s.root, &s.meta, &plan, &task(), &git, &github, &approvals);
    assert_eq!(published.repos[0].held.left_out, ["AGENTS.md"]);
    assert!(published.repos[0].held.committed.is_empty());
    let resets = git.calls_for("reset");
    assert_eq!(resets.len(), 1);
    assert_eq!(resets[0].last().map(String::as_str), Some("AGENTS.md"));
    assert_eq!(git.calls_for("commit").len(), 1);
    // The yes held for that task only.
    assert!(crate::repo::instructions::approved(&approvals).is_empty());
}

#[test]
fn a_change_after_the_yes_is_held_like_one_with_no_yes() {
    // The yes covered "rules"; the file now holds something else, so it stays out.
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let dest = s.root.join("api");
    let approvals = s.meta.join("approvals");
    let git = FakeGit::default().with(
        &dest,
        Clone {
            dirty: true,
            status: Some(" M src/lib.rs\n M AGENTS.md\n".to_owned()),
            ..Clone::default()
        },
    );
    std::fs::write(dest.join("AGENTS.md"), "rules, then more\n").unwrap();
    let blob = crate::repo::instructions::blob_id(b"rules\n");
    crate::repo::instructions::record(&approvals, &dest.join("AGENTS.md"), &blob).unwrap();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &FakeGithub::default(),
        &approvals,
    );
    assert_eq!(published.repos[0].held.left_out, ["AGENTS.md"]);
}

#[test]
fn only_an_unapproved_instruction_change_means_no_commit() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(
        &s.root.join("api"),
        Clone {
            dirty: true,
            status: Some(" M AGENTS.md\n".to_owned()),
            ..Clone::default()
        },
    );
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(git.calls_for("commit").is_empty());
    assert_eq!(published.repos[0].outcome, PrOutcome::Unchanged);
    assert_eq!(published.repos[0].held.left_out, ["AGENTS.md"]);
}

#[test]
fn an_agent_commit_with_an_unapproved_instruction_change_is_flagged_in_the_pull_request() {
    // The agent committed AGENTS.md itself, past the commit check: it goes up, flagged.
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(
        &s.root.join("api"),
        Clone {
            ahead: 1,
            unpushed: 1,
            history: "src/lib.rs\ndocs/AGENTS.md\n".to_owned(),
            ..Clone::default()
        },
    );
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert_eq!(published.repos[0].held.committed, ["docs/AGENTS.md"]);
    let created = github.created.borrow();
    assert!(
        created[0].4.contains("changes docs/AGENTS.md with no yes"),
        "{}",
        created[0].4
    );
}

#[test]
fn attached_files_in_the_repo_are_never_committed() {
    // A one-repo task's agent works in the repo, so a non-picture attachment lands in
    // `<repo>/.sm/attachments/` (sidecar::bridge::files): kept out of the commit and the push.
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let dest = s.root.join("api");
    std::fs::create_dir_all(dest.join(".sm/attachments")).unwrap();
    std::fs::write(dest.join(".sm/attachments/notes.txt"), "private").unwrap();
    let only_attachments = Clone {
        dirty: true,
        status: Some("?? .sm/\n".to_owned()),
        ..Clone::default()
    };
    let git = FakeGit::default().with(&dest, only_attachments);
    let github = FakeGithub::default();
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    // Nothing else changed: no commit, no push, no pull request.
    assert_eq!(published.repos[0].outcome, PrOutcome::Unchanged);
    assert!(git.calls_for("add").is_empty());
    assert!(git.calls_for("commit").is_empty());
    assert!(git.calls_for("push").is_empty());
    // The folder is ignored from now on, for the agent's own commits too.
    assert_eq!(
        std::fs::read_to_string(dest.join(".sm/.gitignore")).unwrap(),
        crate::bridge::files::SM_GITIGNORE
    );

    // With other changes, the commit goes, and `.sm` is unstaged before it.
    let s = setup();
    let dest = s.root.join("api");
    std::fs::create_dir_all(dest.join(".sm/attachments")).unwrap();
    let both = Clone {
        dirty: true,
        status: Some(" M src/lib.rs\n?? .sm/\n".to_owned()),
        ..Clone::default()
    };
    let git = FakeGit::default().with(&dest, both);
    let published = publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    assert!(matches!(published.repos[0].outcome, PrOutcome::Opened(_)));
    let calls = git.calls();
    let at = |verb: &str| {
        calls
            .iter()
            .position(|c| c.iter().any(|a| a == verb))
            .unwrap()
    };
    assert!(
        at("add") < at("reset") && at("reset") < at("commit"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.ends_with(&[
            "reset".to_owned(),
            "-q".to_owned(),
            "--".to_owned(),
            ".sm".to_owned()
        ])),
        "{calls:?}"
    );
}

// ---- the words of a pull request (Dec 29) ----------------------------------------------------

fn worded(ask: Option<&str>, answer: Option<&str>) -> TaskRef {
    TaskRef {
        ask: ask.map(str::to_owned),
        answer: answer.map(str::to_owned),
        ..task()
    }
}

#[test]
fn the_title_is_the_answers_first_line_when_short_and_plain() {
    let p = entry("acme/api", "api");
    let t = worded(
        Some("make the login page work"),
        Some("## Fixed the login redirect\n\nIt now goes back to the page you came from."),
    );
    assert_eq!(title_for(&t, &p, false, &[]), "Fixed the login redirect");
    let long = "x ".repeat(60);
    let t = worded(
        Some("Make the login page work on phones, please, and keep the old cookie name"),
        Some(&long),
    );
    // A long answer: the ask in a private repo, cut at a word.
    let private = title_for(&t, &p, true, &[]);
    assert!(
        private.starts_with("Make the login page work on phones"),
        "{private}"
    );
    assert!(private.chars().count() <= 71, "{private}");
    // A public repo never shows the person's ask.
    assert_eq!(title_for(&t, &p, false, &[]), PLAIN_TITLE);
    // Code in the first line is not a title.
    let t = worded(None, Some("`cargo test` passes now"));
    assert_eq!(title_for(&t, &p, false, &[]), PLAIN_TITLE);
}

/// Jan 1 live run: no task title, an answer that only said it was done (or a last line about a
/// refused check), a public repo: the pull request was "Changes from a Laelaps task". It now says
/// which files changed.
#[test]
fn a_title_with_nothing_better_says_which_files_changed() {
    let p = entry("howlerops/laelaps-signin-test", "laelaps-signin-test");
    let file = |path: &str, change| ChangedFile {
        path: path.to_owned(),
        change,
    };
    let notes = [file("notes.md", FileChange::Added)];
    let t = worded(
        Some("Write a small note about nsh in notes.md"),
        Some("All four steps are done.\n1. NSH is a Rust-based UI framework."),
    );
    assert_eq!(title_for(&t, &p, false, &notes), "Add notes.md");
    let t = worded(None, None);
    assert_eq!(title_for(&t, &p, false, &notes), "Add notes.md");
    assert_eq!(title_for(&t, &p, false, &[]), PLAIN_TITLE);
    assert_eq!(
        title_for(
            &t,
            &p,
            false,
            &[
                file("src/a.rs", FileChange::Changed),
                file("src/b.rs", FileChange::Changed)
            ]
        ),
        "Change src/a.rs and src/b.rs"
    );
    assert_eq!(
        title_for(
            &t,
            &p,
            false,
            &[
                file("README.md", FileChange::Changed),
                file("old.txt", FileChange::Removed)
            ]
        ),
        "Change README.md, remove old.txt"
    );
    let many: Vec<ChangedFile> = (0..4)
        .map(|n| file(&format!("ui/screens/s{n}.tsx"), FileChange::Changed))
        .collect();
    assert_eq!(
        title_for(&t, &p, false, &many),
        "Change 4 files in ui/screens"
    );
    // A plain answer still comes first, and a private repo's ask after the files.
    let t = worded(
        Some("make the login work"),
        Some("Fixed the login redirect"),
    );
    assert_eq!(title_for(&t, &p, false, &notes), "Fixed the login redirect");
    let t = worded(Some("make the login work"), Some("Done."));
    assert_eq!(title_for(&t, &p, true, &notes), "Add notes.md");
}

#[test]
fn a_line_that_only_says_it_is_done_is_no_title() {
    for line in [
        "All four steps are done.",
        "Done",
        "Everything is complete",
        "I'm finished",
        "All 3 steps are done",
    ] {
        assert!(only_says_done(line), "{line}");
    }
    for line in [
        "Fixed the login redirect",
        "Done: the login redirect works",
        "Add a dark mode toggle",
    ] {
        assert!(!only_says_done(line), "{line}");
    }
}

#[test]
fn the_words_ping_nobody_close_nothing_and_hold_no_key() {
    let p = entry("acme/api", "api");
    let key = fake_token();
    let t = worded(
        None,
        Some(&format!(
            "Fixes #12 for @octocat\nThe token {key} is gone.\nMore\nlines\nhere\nand\nhere\ntoo"
        )),
    );
    let title = title_for(&t, &p, false, &[]);
    assert!(
        !title.contains("#12") && !title.contains("@octocat"),
        "{title}"
    );
    assert!(
        title.contains("Fixes #\u{2060}12") && title.contains("@\u{2060}octocat"),
        "{title}"
    );
    let body = body(&t, &p, true, &[]);
    assert!(!body.contains(&key), "{body}");
    assert!(body.contains("[redacted]"), "{body}");
    assert!(!body.contains("too"), "only the first lines: {body}");
    assert!(
        body.ends_with("review it before marking it ready.\n"),
        "{body}"
    );
}

#[test]
fn a_build_of_an_idea_says_nothing_of_it_in_a_public_repo() {
    let p = RepoPlan {
        brief: Some(3),
        ..entry("acme/api", "api")
    };
    let t = worded(
        Some("Build \"A secret plan\" from brief 3."),
        Some("The secret plan works.\nI guessed its colours."),
    );
    assert_eq!(title_for(&t, &p, false, &[]), "Build 3 from Laelaps");
    let public = body(&t, &p, false, &[]);
    assert!(!public.contains("secret") && !public.contains("guessed"));
    assert!(public.starts_with("This draft was opened by Laelaps"));
    // In a private one it is named by what was asked for, and says what came of it.
    let named = "Build \"A secret plan\" from brief 3.";
    assert_eq!(title_for(&t, &p, true, &[]), named);
    assert!(body(&t, &p, true, &[]).contains("I guessed its colours."));
}

/// Dec 30 live run: the failed clone's reason read "Remote branch [redacted] not found", since
/// the branch `laelaps-no-such-branch-1798647708` is 33 characters of letters and digits. Words
/// and numbers joined by `-` stay; keys and tokens, hyphenated or not, are still cut.
#[test]
fn a_branch_named_with_words_and_a_number_is_not_taken_for_a_secret() {
    let reason = failure_reason(
        "fatal: Remote branch laelaps-no-such-branch-1798647708 not found in upstream origin",
    );
    assert_eq!(
        reason,
        "fatal: Remote branch laelaps-no-such-branch-1798647708 not found in upstream origin"
    );
    for name in [
        "release_2026_12_30_nightly_build_of_the_app",
        "feature/add-the-weekly-backup-of-shared-memory-218",
    ] {
        assert!(
            failure_reason(&format!("no branch {name}")).contains(name),
            "{name}"
        );
    }
    for secret in [
        "550e8400-e29b-41d4-a716-446655440000-0f3c9a1b".to_owned(),
        "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MGFiY2RlZmdo".to_owned(),
        "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5bC7d-eF9g".to_owned(),
        format!("abc-{}", "x9".repeat(16)),
    ] {
        let reason = failure_reason(&format!("push refused with {secret}"));
        assert!(!reason.contains(&secret), "{reason}");
        assert!(reason.contains("[redacted]"), "{reason}");
    }
}

/// Jan 1 (real-model run): with git itself, a new folder's files are each on their own line, so the
/// title names the file and an instruction file inside a new folder is seen before the commit.
#[test]
fn files_in_a_new_folder_are_each_seen() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    std::fs::create_dir_all(app.join("notes")).unwrap();
    std::fs::create_dir_all(app.join("docs")).unwrap();
    let git = crate::repo::CommandGit::default();
    let run = |args: &[&str]| {
        let mut all = vec!["-C".to_owned(), app.display().to_string()];
        all.extend(args.iter().map(|a| (*a).to_owned()));
        git.read(&all).unwrap()
    };
    run(&["init", "-q", "-b", "main"]);
    std::fs::write(app.join("notes/hello.txt"), "hello\n").unwrap();
    let status = run(STATUS);
    assert_eq!(status.trim(), "?? notes/hello.txt");
    assert_eq!(
        files_title(&changed_files(&status, &[])).as_deref(),
        Some("Add notes/hello.txt")
    );
    std::fs::write(app.join("docs/AGENTS.md"), "rules\n").unwrap();
    let paths = status_paths(&run(STATUS));
    assert!(paths.contains(&"docs/AGENTS.md".to_owned()), "{paths:?}");
    let approvals = root.path().join("approvals");
    let held = unapproved(&paths, &app, &approvals, |_| "blob".to_owned());
    assert_eq!(held, ["docs/AGENTS.md"]);
}

#[test]
fn the_flow_asks_git_for_every_new_file() {
    let s = setup();
    let plan = vec![entry("acme/api", "api")];
    let git = FakeGit::default().with(&s.root.join("api"), Clone::default());
    let github = FakeGithub::default();
    publish(
        &s.root,
        &s.meta,
        &plan,
        &task(),
        &git,
        &github,
        &s.meta.join("approvals"),
    );
    let calls = git.calls_for("status");
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|call| call.contains(&"--untracked-files=all".to_owned())),
        "{calls:?}"
    );
}

/// Deeply nested new folders and a renamed folder: each file on its own line, with its new name.
#[test]
fn nested_and_renamed_folders_show_each_file() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    std::fs::create_dir_all(app.join("old")).unwrap();
    let git = crate::repo::CommandGit::default();
    let run = |args: &[&str]| {
        let mut all = vec!["-C".to_owned(), app.display().to_string()];
        all.extend(args.iter().map(|a| (*a).to_owned()));
        git.read(&all).unwrap()
    };
    run(&["init", "-q", "-b", "main"]);
    std::fs::write(app.join("old/CLAUDE.md"), "rules\n").unwrap();
    run(&["add", "-A"]);
    run(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "-m",
        "one",
    ]);
    run(&["mv", "old", "new"]);
    std::fs::create_dir_all(app.join("a/b/c/d")).unwrap();
    std::fs::write(app.join("a/b/c/d/AGENTS.md"), "more rules\n").unwrap();
    std::fs::write(app.join("a/b/c/d/.env"), "made-up\n").unwrap();
    let paths = status_paths(&run(STATUS));
    for path in ["new/CLAUDE.md", "a/b/c/d/AGENTS.md", "a/b/c/d/.env"] {
        assert!(paths.contains(&path.to_owned()), "{path} in {paths:?}");
    }
    let approvals = root.path().join("approvals");
    let mut held = unapproved(&paths, &app, &approvals, |_| "blob".to_owned());
    held.sort();
    assert_eq!(held, ["a/b/c/d/AGENTS.md", "new/CLAUDE.md"]);
}
