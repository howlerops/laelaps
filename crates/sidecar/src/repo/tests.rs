//! M4-003: the runner's side of a workspace made from repos, with a fake git and fake issues.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use super::*;

/// Records every git call; a call whose args mention a repo in `fail` fails. A successful clone
/// creates `<dest>/.git`, as git does.
#[derive(Default)]
struct FakeGit {
    calls: RefCell<Vec<Vec<String>>>,
    fail: Vec<String>,
    /// Clones without their work branch (a fork's, at its first start), by a part of their path.
    no_branch: Vec<String>,
}

impl Git for FakeGit {
    /// The one thing `prepare` reads: whether a clone has its work branch. Not in `calls`.
    fn read(&self, args: &[String]) -> Result<String, String> {
        assert!(args.contains(&"--verify".to_owned()), "{args:?}");
        match self.no_branch.iter().any(|d| args[1].ends_with(d.as_str())) {
            true => Err("git failed".to_owned()),
            false => Ok(String::new()),
        }
    }

    fn run(&self, args: &[String]) -> Result<(), String> {
        self.calls.borrow_mut().push(args.to_vec());
        if self
            .fail
            .iter()
            .any(|repo| args.iter().any(|a| a.contains(repo.as_str())))
        {
            return Err("fatal: repository not found".to_owned());
        }
        if args.get(2).map(String::as_str) == Some("clone") {
            let dest = args.last().unwrap();
            std::fs::create_dir_all(Path::new(dest).join(".git")).unwrap();
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeIssues {
    issues: HashMap<(String, u32), Issue>,
    asked: RefCell<Vec<(String, u32)>>,
}

impl FakeIssues {
    fn with(mut self, repo: &str, number: u32, title: &str, body: &str) -> Self {
        self.issues.insert(
            (repo.to_owned(), number),
            Issue {
                title: title.to_owned(),
                body: body.to_owned(),
                html_url: format!("https://github.com/{repo}/issues/{number}"),
            },
        );
        self
    }
}

impl Issues for FakeIssues {
    fn issue(&self, repo: &str, number: u32) -> Result<Issue, String> {
        self.asked.borrow_mut().push((repo.to_owned(), number));
        self.issues
            .get(&(repo.to_owned(), number))
            .cloned()
            .ok_or_else(|| "GitHub answered 404 Not Found".to_owned())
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

fn fake_token() -> String {
    format!("gh{}{}", "p_", "FAKE".repeat(9))
}

fn key_shaped(text: &str) -> bool {
    text.contains(&fake_token())
        || [
            "ghp_",
            "gho_",
            "ghs_",
            "github_pat_",
            "x-access-token",
            "@github.com",
        ]
        .iter()
        .any(|p| text.contains(p))
}

#[test]
fn the_plan_reads_as_the_hub_writes_it() {
    let text = r#"[{"repo":"acme/app","issue":12,"dir":"app","work_branch":"sm/fix-login"},
                   {"repo":"acme/web","branch":"dev","dir":"web","work_branch":"sm/fix-login"}]"#;
    let plan = parse_plan(text).unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].issue, Some(12));
    assert_eq!(plan[1].branch.as_deref(), Some("dev"));
    assert!(parse_plan("{\"repo\":1}").is_err());
    let env = |value: &'static str| move |name: &str| (name == REPOS_ENV).then(|| value.to_owned());
    assert!(plan_from_env(env("")).is_none());
    assert!(plan_from_env(|_| None).is_none());
    assert_eq!(plan_from_env(env(text)).unwrap().unwrap(), plan);
}

#[test]
fn clones_each_repo_and_checks_out_its_work_branch_with_no_token() {
    let root = tempfile::tempdir().unwrap();
    let meta = root.path().join(".sm");
    let mut web = entry("acme/web", "web");
    web.branch = Some("dev".to_owned());
    let plan = [entry("acme/app", "app"), web];
    let git = FakeGit::default();
    let prepared = prepare(root.path(), &meta, &plan, &git, &FakeIssues::default());
    assert!(prepared.repos.iter().all(|r| r.outcome == Outcome::Cloned));
    let calls = git.calls.borrow();
    let app = root.path().join("app").display().to_string();
    let web = root.path().join("web").display().to_string();
    assert_eq!(
        calls[0],
        [
            "-c",
            "credential.helper=",
            "clone",
            "--",
            "https://github.com/acme/app.git",
            &app
        ]
    );
    assert_eq!(calls[1], ["-C", &app, "checkout", "-B", "sm/fix-login"]);
    assert_eq!(
        calls[2],
        [
            "-c",
            "credential.helper=",
            "clone",
            "--branch",
            "dev",
            "--",
            "https://github.com/acme/web.git",
            &web
        ]
    );
    assert_eq!(calls[3], ["-C", &web, "checkout", "-B", "sm/fix-login"]);
    for call in calls.iter() {
        let joined = call.join(" ");
        assert!(!key_shaped(&joined), "no credential in git args: {joined}");
    }
    let report: Value =
        serde_json::from_slice(&std::fs::read(meta.join(REPORT_FILE)).unwrap()).unwrap();
    assert_eq!(report["repos"][0]["status"], "cloned");
    assert_eq!(report["repos"][1]["dir"], "web");
    assert!(prepared.seed.is_none());
    assert!(!meta.join(SEED_FILE).exists(), "no issue, no seed");
}

#[test]
fn an_existing_clone_is_left_as_it_is() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("app/.git")).unwrap();
    let plan = [entry("acme/app", "app"), entry("acme/web", "web")];
    let git = FakeGit::default();
    let prepared = prepare(
        root.path(),
        &root.path().join(".sm"),
        &plan,
        &git,
        &FakeIssues::default(),
    );
    assert_eq!(prepared.repos[0].outcome, Outcome::Present);
    assert_eq!(prepared.repos[1].outcome, Outcome::Cloned);
    let calls = git.calls.borrow();
    assert_eq!(calls.len(), 2, "only web is cloned and checked out");
    assert!(calls.iter().all(|c| !c.join(" ").contains("acme/app")));
    // A second run (a wake) clones nothing.
    let again = FakeGit::default();
    let prepared = prepare(
        root.path(),
        &root.path().join(".sm"),
        &plan,
        &again,
        &FakeIssues::default(),
    );
    assert!(prepared.repos.iter().all(|r| r.outcome == Outcome::Present));
    assert!(again.calls.borrow().is_empty());
}

#[test]
fn a_forks_clone_goes_on_its_own_work_branch() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("app/.git")).unwrap();
    std::fs::create_dir_all(root.path().join("web/.git")).unwrap();
    let plan = [entry("acme/app", "app"), entry("acme/web", "web")];
    let git = FakeGit {
        no_branch: vec!["app".to_owned()],
        ..FakeGit::default()
    };
    let prepared = prepare(
        root.path(),
        &root.path().join(".sm"),
        &plan,
        &git,
        &FakeIssues::default(),
    );
    assert!(prepared.repos.iter().all(|r| r.outcome == Outcome::Present));
    let app = root.path().join("app").display().to_string();
    assert_eq!(
        *git.calls.borrow(),
        [["-C", &app, "checkout", "-b", "sm/fix-login"].map(str::to_owned)]
    );
}

/// The same with git itself: the new branch starts where the source stood, and what was not
/// committed is still there; a wake after the agent switched branches moves nothing.
#[test]
fn a_forks_clone_keeps_the_sources_uncommitted_changes() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let git = CommandGit::default();
    let run = |args: &[&str]| {
        let mut all = vec!["-C".to_owned(), app.display().to_string()];
        all.extend(args.iter().map(|a| (*a).to_owned()));
        git.read(&all).unwrap()
    };
    run(&["init", "-q", "-b", "sm/source"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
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
    std::fs::write(app.join("a.txt"), "two\n").unwrap();
    let plan = [entry("acme/app", "app")];
    let start = || {
        prepare(
            root.path(),
            &root.path().join(".sm"),
            &plan,
            &git,
            &FakeIssues::default(),
        )
    };
    assert_eq!(start().repos[0].outcome, Outcome::Present);
    let head = || run(&["rev-parse", "--abbrev-ref", "HEAD"]);
    assert_eq!(head().trim(), "sm/fix-login");
    assert_eq!(run(&["status", "--porcelain"]).trim(), "M a.txt");
    run(&["checkout", "-q", "-b", "other"]);
    start();
    assert_eq!(head().trim(), "other");
}

#[test]
fn owner_name_directories_are_used_as_planned() {
    let root = tempfile::tempdir().unwrap();
    let plan = [
        entry("acme/app", "acme-app"),
        entry("other/app", "other-app"),
    ];
    let git = FakeGit::default();
    prepare(
        root.path(),
        &root.path().join(".sm"),
        &plan,
        &git,
        &FakeIssues::default(),
    );
    assert!(root.path().join("acme-app/.git").exists());
    assert!(root.path().join("other-app/.git").exists());
    let calls = git.calls.borrow();
    assert!(calls[0].contains(&"https://github.com/acme/app.git".to_owned()));
    assert!(calls[2].contains(&"https://github.com/other/app.git".to_owned()));
}

#[test]
fn a_failed_clone_does_not_stop_the_others() {
    let root = tempfile::tempdir().unwrap();
    let meta = root.path().join(".sm");
    let plan = [
        entry("acme/private", "private"),
        entry("acme/app", "app"),
        RepoPlan {
            dir: "../escape".to_owned(),
            ..entry("acme/bad", "bad")
        },
        RepoPlan {
            branch: Some("--upload-pack=x".to_owned()),
            ..entry("acme/opt", "opt")
        },
    ];
    let git = FakeGit {
        fail: vec!["acme/private".to_owned()],
        ..FakeGit::default()
    };
    let prepared = prepare(root.path(), &meta, &plan, &git, &FakeIssues::default());
    assert_eq!(
        prepared.repos[0].outcome,
        Outcome::Failed("fatal: repository not found".to_owned())
    );
    assert_eq!(prepared.repos[1].outcome, Outcome::Cloned);
    assert!(matches!(prepared.repos[2].outcome, Outcome::Failed(_)));
    assert!(matches!(prepared.repos[3].outcome, Outcome::Failed(_)));
    let calls = git.calls.borrow();
    assert_eq!(
        calls.len(),
        3,
        "private's clone, then app's clone and checkout"
    );
    assert!(
        calls
            .iter()
            .all(|c| !c.join(" ").contains("escape") && !c.join(" ").contains("upload-pack")),
        "an unsafe entry never reaches git"
    );
    let report: Value =
        serde_json::from_slice(&std::fs::read(meta.join(REPORT_FILE)).unwrap()).unwrap();
    assert_eq!(report["repos"][0]["status"], "failed");
    assert_eq!(report["repos"][0]["reason"], "fatal: repository not found");
    assert_eq!(report["repos"][1]["status"], "cloned");
    // Dec 29: the agent is told once, in the first prompt, which repos are missing and why.
    let seed = prepared
        .seed
        .expect("a failed clone seeds the first prompt");
    assert!(seed.starts_with("Laelaps could not clone these repos"));
    assert!(seed.contains("- acme/private: fatal: repository not found"));
    assert!(seed.contains("- acme/bad: "));
    assert!(!seed.contains("acme/app:"));
    assert_eq!(std::fs::read_to_string(meta.join(SEED_FILE)).unwrap(), seed);
    // And the runner can read them back to tell the person.
    let failed = failed_clones(&meta);
    assert_eq!(
        failed
            .iter()
            .map(|(repo, _)| repo.as_str())
            .collect::<Vec<_>>(),
        ["acme/private", "acme/bad", "acme/opt"]
    );
    assert_eq!(failed[0].1, "fatal: repository not found");
}

#[test]
fn an_issue_whose_repo_failed_to_clone_does_not_say_it_was_cloned() {
    let root = tempfile::tempdir().unwrap();
    let meta = root.path().join(".sm");
    let mut app = entry("acme/app", "app");
    app.issue = Some(3);
    let git = FakeGit {
        fail: vec!["acme/app".to_owned()],
        ..FakeGit::default()
    };
    let prepared = prepare(root.path(), &meta, &[app], &git, &FakeIssues::default());
    let seed = prepared.seed.unwrap();
    assert!(seed.contains("- acme/app: fatal: repository not found"));
    assert!(seed.contains("Laelaps could not clone this repo, so it is not in the workspace."));
    assert!(!seed.contains("The repo is cloned in"));
}

#[test]
fn without_a_report_no_clone_failed() {
    let dir = tempfile::tempdir().unwrap();
    assert!(failed_clones(dir.path()).is_empty());
}

#[test]
fn issues_seed_the_first_prompt_once() {
    let root = tempfile::tempdir().unwrap();
    let meta = root.path().join(".sm");
    let mut app = entry("acme/app", "app");
    app.issue = Some(12);
    let mut web = entry("acme/web", "web");
    web.issue = Some(3);
    let plan = [app, web, entry("acme/docs", "docs")];
    let issues = FakeIssues::default().with(
        "acme/app",
        12,
        "Login fails on Safari",
        "Steps:\n1. open /login\n2. it spins",
    );
    let prepared = prepare(root.path(), &meta, &plan, &FakeGit::default(), &issues);
    let seed = prepared.seed.clone().expect("a seed");
    let app_dir = root.path().join("app").display().to_string();
    assert!(seed.starts_with("Work on these GitHub issues.\n"), "{seed}");
    assert!(
        seed.contains("## acme/app#12: Login fails on Safari\n"),
        "{seed}"
    );
    assert!(
        seed.contains("https://github.com/acme/app/issues/12\n"),
        "{seed}"
    );
    assert!(
        seed.contains(&format!(
            "The repo is cloned in {app_dir} on branch sm/fix-login."
        )),
        "{seed}"
    );
    assert!(
        seed.contains("Steps:\n1. open /login\n2. it spins"),
        "{seed}"
    );
    // An issue that cannot be read is still named, with why.
    assert!(
        seed.contains("## acme/web#3 (its text could not be read: GitHub answered 404 Not Found)"),
        "{seed}"
    );
    assert!(
        seed.contains("https://github.com/acme/web/issues/3\n"),
        "{seed}"
    );
    assert!(
        !seed.contains("acme/docs"),
        "a repo with no issue is not in the seed"
    );
    assert!(!key_shaped(&seed));
    assert_eq!(std::fs::read_to_string(meta.join(SEED_FILE)).unwrap(), seed);
    assert_eq!(issues.asked.borrow().len(), 2);
    let report: Value =
        serde_json::from_slice(&std::fs::read(meta.join(REPORT_FILE)).unwrap()).unwrap();
    assert_eq!(
        report["repos"][0]["issue"]["title"],
        "Login fails on Safari"
    );
    assert!(report["repos"][1]["issue"]["error"].is_string());
    // A wake: the seed is there, so no issue is read again and it is not rewritten.
    let again = FakeIssues::default();
    let prepared = prepare(root.path(), &meta, &plan, &FakeGit::default(), &again);
    assert!(prepared.seed.is_none());
    assert!(again.asked.borrow().is_empty());
    assert_eq!(std::fs::read_to_string(meta.join(SEED_FILE)).unwrap(), seed);
}

#[test]
fn one_issue_reads_as_one_and_a_long_body_is_cut() {
    let mut app = entry("acme/app", "app");
    app.issue = Some(1);
    let issue: Result<Issue, String> = Ok(Issue {
        title: " Title ".to_owned(),
        body: "x".repeat(30_000),
        html_url: "https://github.com/acme/app/issues/1".to_owned(),
    });
    let seed = seed_prompt(Path::new("/workspace"), &[(&app, &issue, true)]);
    assert!(seed.starts_with("Work on this GitHub issue.\n\n## acme/app#1: Title\n"));
    assert!(seed.contains("The repo is cloned in /workspace/app on branch sm/fix-login."));
    assert!(seed.len() < 21_000, "{}", seed.len());
    assert!(seed.trim_end().ends_with('…'));
}

#[test]
fn the_clone_url_and_args_never_hold_a_credential() {
    let mut e = entry("acme/app", "app");
    e.branch = Some("main".to_owned());
    assert_eq!(clone_url("acme/app"), "https://github.com/acme/app.git");
    let args = clone_args(&e, Path::new("/workspace/app"));
    assert!(args.contains(&"credential.helper=".to_owned()));
    let dash = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(args[dash + 1], "https://github.com/acme/app.git");
    assert!(!key_shaped(&args.join(" ")));
}

// ---- M4-007b: readiness and the seed of the launch thread -------------------------------------

#[tokio::test]
async fn readiness_opens_when_the_signal_is_dropped() {
    assert!(Readiness::ready().is_ready());
    let (signal, mut readiness) = Readiness::pending();
    let mut other = readiness.clone();
    assert!(!readiness.is_ready());
    let waiting = tokio::spawn(async move {
        other.wait().await;
        other.is_ready()
    });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    drop(signal);
    assert!(waiting.await.unwrap());
    readiness.wait().await;
    assert!(readiness.is_ready());
}

#[tokio::test]
async fn a_prepare_that_panics_still_opens_the_gate() {
    let (signal, mut readiness) = Readiness::pending();
    let joined = std::thread::spawn(move || {
        let _open_when_done = signal;
        panic!("prepare failed");
    })
    .join();
    assert!(joined.is_err());
    readiness.wait().await;
    assert!(readiness.is_ready());
}

#[test]
fn the_seed_goes_to_the_first_task_only_and_again_to_that_task() {
    let dir = tempfile::TempDir::new().unwrap();
    let meta = dir.path();
    // No seed: nothing, and nothing recorded.
    assert_eq!(take_seed(meta, "th_1", "tk_1"), None);
    assert!(!meta.join(SEED_USED_FILE).exists());

    std::fs::write(meta.join(SEED_FILE), "Work on this GitHub issue.\n").unwrap();
    assert_eq!(
        take_seed(meta, "th_1", "tk_1").as_deref(),
        Some("Work on this GitHub issue.\n")
    );
    // The same dispatch delivered again: the same text.
    assert_eq!(
        take_seed(meta, "th_1", "tk_1").as_deref(),
        Some("Work on this GitHub issue.\n")
    );
    // Any other task, in this thread or another: none.
    assert_eq!(take_seed(meta, "th_1", "tk_2"), None);
    assert_eq!(take_seed(meta, "th_2", "tk_9"), None);
}

#[test]
fn a_blank_seed_is_no_seed() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join(SEED_FILE), " \n").unwrap();
    assert_eq!(take_seed(dir.path(), "th_1", "tk_1"), None);
    assert!(!dir.path().join(SEED_USED_FILE).exists());
}

#[test]
fn the_launch_thread_is_read_from_the_env_when_it_is_an_id() {
    let env = |value: &'static str| {
        move |name: &str| (name == LAUNCH_THREAD_ENV).then(|| value.to_owned())
    };
    assert_eq!(
        launch_thread_from_env(env("th_0123abcd")).as_deref(),
        Some("th_0123abcd")
    );
    assert_eq!(launch_thread_from_env(env("")), None);
    assert_eq!(launch_thread_from_env(env("not an id")), None);
    assert_eq!(launch_thread_from_env(|_: &str| None), None);
}

/// Runs git in `dir`; its output.
fn sh_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A GitHub with one commit on `main`, and a workspace started ahead of its task from it (M7-020):
/// its clone waits on a branch named after nothing.
fn started_early(tmp: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (origin, root) = (tmp.join("origin"), tmp.join("workspace"));
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    sh_git(&origin, &["init", "-q", "-b", "main"]);
    std::fs::write(origin.join("a.txt"), "one").unwrap();
    sh_git(&origin, &["add", "."]);
    sh_git(&origin, &["commit", "-qm", "one"]);
    sh_git(tmp, &["clone", "-q", "origin", "workspace/api"]);
    sh_git(
        &root.join("api"),
        &["checkout", "-q", "-B", "sm/early-ws-1"],
    );
    (origin, root)
}

fn early_entry() -> RepoPlan {
    RepoPlan {
        work_branch: "sm/early-ws-1".to_owned(),
        ..entry("acme/api", "api")
    }
}

#[test]
fn a_clone_made_while_the_person_typed_starts_the_task_from_the_newest_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let (origin, root) = started_early(tmp.path());
    let meta = tmp.path().join("meta");
    std::fs::create_dir_all(&meta).unwrap();
    std::fs::write(
        meta.join(SEED_FILE),
        "The work branch is `sm/early-ws-1`.\n",
    )
    .unwrap();
    // Somebody pushed meanwhile.
    std::fs::write(origin.join("a.txt"), "two").unwrap();
    sh_git(&origin, &["commit", "-qam", "two"]);

    let plan = vec![early_entry()];
    let git = CommandGit { run_as: None };
    settle(&root, &meta, &plan, "sm/fix-login", &git);

    let clone = root.join("api");
    assert_eq!(
        sh_git(&clone, &["branch", "--format=%(refname:short)"]),
        "main\nsm/fix-login"
    );
    assert_eq!(
        sh_git(&clone, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "sm/fix-login"
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("a.txt")).unwrap(),
        "two",
        "from the newest commit"
    );
    assert_eq!(
        std::fs::read_to_string(meta.join(SEED_FILE)).unwrap(),
        "The work branch is `sm/fix-login`.\n"
    );
    // The pull request goes by the task's branch, though this runner's plan is the old one.
    assert_eq!(planned(&meta, plan)[0].work_branch, "sm/fix-login");
    // A copy of this workspace has a branch of its own.
    let copy = RepoPlan {
        work_branch: "sm/second".to_owned(),
        ..early_entry()
    };
    assert_eq!(planned(&meta, vec![copy])[0].work_branch, "sm/second");
}

#[test]
fn a_clone_goes_on_the_tasks_branch_when_github_does_not_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let (origin, root) = started_early(tmp.path());
    std::fs::remove_dir_all(origin).unwrap();
    let git = CommandGit { run_as: None };
    settle(
        &root,
        &tmp.path().join("meta"),
        &[early_entry()],
        "sm/fix-login",
        &git,
    );
    assert_eq!(
        sh_git(&root.join("api"), &["branch", "--format=%(refname:short)"]),
        "main\nsm/fix-login"
    );
}

#[test]
fn a_branch_that_is_no_branch_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (_origin, root) = started_early(tmp.path());
    let meta = tmp.path().join("meta");
    for odd in ["--force", "", "a b"] {
        let git = FakeGit::default();
        settle(&root, &meta, &[early_entry()], odd, &git);
        assert!(git.calls.borrow().is_empty(), "{odd:?}");
    }
    assert_eq!(
        planned(&meta, vec![early_entry()])[0].work_branch,
        "sm/early-ws-1"
    );
}
