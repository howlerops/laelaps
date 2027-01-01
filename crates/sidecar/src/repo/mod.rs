//! The repos a cloud workspace is made from (M4-003), cloned by the runner in the sandbox.
//!
//! The hub hands the plan over as [`REPOS_ENV`] (`SM_REPOS`) at every start and wake: a JSON
//! array of `{repo, branch?, issue?, dir, work_branch, brief?}` (`hub::workspaces::repos::RepoPlan`).
//! [`prepare`] clones each repo that is not there yet into `<root>/<dir>`
//! (`git clone [--branch <branch>] https://github.com/<owner>/<repo>.git`), checks out its work
//! branch (`git checkout -B <work_branch>`), and leaves a clone that is already there as it is
//! (a wake restores `/workspace`). A clone that came with a fork's files (M4-013a) is on the
//! source's work branch and has none of this workspace's: it goes on this workspace's own from
//! where it stands, uncommitted changes and all ([`own_branch`]), so the fork's work never lands on
//! the source's pull request. Git runs with `GIT_TERMINAL_PROMPT=0`, no credential helper and
//! no credential in its URL, arguments or environment: the Workspace DO's outbound handler adds
//! the GitHub token at the edge, for the chosen repos' paths only (M4-004). A clone that fails is
//! recorded and the others go on.
//!
//! Repos given with an issue have it read from `api.github.com` (title, body, link) and turned
//! into the workspace's first prompt ([`seed_prompt`]), written once to `<meta>/seed.md`. The
//! runner puts it before the first prompt of the thread a workspace is launched with (M4-007b,
//! [`take_seed`]), and holds that prompt until [`prepare`] is done ([`Readiness`]).
//! `<meta>/repos.json` records what became of each repo.
//!
//! A workspace may start ahead of its task, while the person still types it (M7-020). Its clones then
//! wait on a branch of no meaning, and [`settle`] puts them on the task's own, made from the newest
//! commit, when the task comes.
//!
//! When a task settles, [`pr::publish`] pushes each repo whose tree changed and opens one draft
//! pull request per repo (M6-001).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The env var the hub puts the plan in.
pub const REPOS_ENV: &str = "SM_REPOS";
/// The file the first prompt is written to, under the meta directory.
pub const SEED_FILE: &str = "seed.md";
/// The file each repo's result is written to, under the meta directory.
pub const REPORT_FILE: &str = "repos.json";
/// The record of the task the seed went to, under the meta directory (M4-007b).
pub const SEED_USED_FILE: &str = "seed.used";
/// The variable the hub names the workspace's launch thread in (M4-007b), at every start and wake
/// of a workspace made with a task.
pub const LAUNCH_THREAD_ENV: &str = "SM_LAUNCH_THREAD";
/// The record of the work branch the task brought (M7-020), under the meta directory: lines of `<the
/// plan's> <the task's>`. It stands in for the plan's until the hub hands over a plan that has the
/// task's own, at the next start ([`planned`]).
pub const WORK_BRANCH_FILE: &str = "work-branch";
const BODY_MAX_CHARS: usize = 20_000;
const REASON_MAX_CHARS: usize = 300;

/// One repo of the plan, as the hub sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoPlan {
    /// `owner/name`.
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u32>,
    /// The directory under the workspace root.
    pub dir: String,
    /// The branch checked out after the clone.
    pub work_branch: String,
    /// The number of the brief this task builds (APP-001): an idea is private to the people who have
    /// it, so nothing in a public repo names it or quotes the answer about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<i64>,
}

/// Reads the plan from [`REPOS_ENV`]'s value.
pub fn parse_plan(text: &str) -> Result<Vec<RepoPlan>, String> {
    serde_json::from_str(text).map_err(|e| format!("{REPOS_ENV} is not a repo plan: {e}"))
}

/// The plan in the environment: `None` when [`REPOS_ENV`] is unset or empty.
pub fn plan_from_env(
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<Result<Vec<RepoPlan>, String>> {
    lookup(REPOS_ENV)
        .filter(|text| !text.trim().is_empty())
        .map(|text| parse_plan(&text))
}

fn plain(text: &str, extra: &[u8]) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || extra.contains(&b))
}

fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 255
        && !branch.starts_with(['-', '/', '.'])
        && !branch.contains("..")
        && !branch
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
}

/// Why an entry cannot be used (the hub checks the same and more; this guards the paths and
/// arguments the runner builds from it).
fn entry_problem(entry: &RepoPlan) -> Option<&'static str> {
    let repo_ok = entry.repo.split_once('/').is_some_and(|(owner, name)| {
        plain(owner, b"") && plain(name, b"") && name != "." && name != ".."
    });
    if !repo_ok {
        return Some("repo is not owner/name");
    }
    if !plain(&entry.dir, b"") || entry.dir.starts_with(['.', '-']) {
        return Some("dir is not a plain directory name");
    }
    if entry.branch.as_deref().is_some_and(|b| !safe_branch(b)) || !safe_branch(&entry.work_branch)
    {
        return Some("branch is not a safe branch name");
    }
    None
}

/// Runs git (`args` as given, after `git`). The real one is [`CommandGit`]; tests use a fake.
pub trait Git {
    /// Runs `git <args>`; the error is a short reason (git's last line of stderr).
    fn run(&self, args: &[String]) -> Result<(), String>;

    /// Runs `git <args>` and returns what it printed (M6-001 reads status and counts this way).
    /// The default runs it and returns nothing.
    fn read(&self, args: &[String]) -> Result<String, String> {
        self.run(args).map(|()| String::new())
    }
}

/// A GitHub issue, as the seed prompt uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub title: String,
    pub body: String,
    pub html_url: String,
}

/// Reads issues. The real one is [`GithubIssues`]; tests use a fake.
pub trait Issues {
    /// `GET https://api.github.com/repos/<repo>/issues/<number>`, with no credential of its own.
    fn issue(&self, repo: &str, number: u32) -> Result<Issue, String>;
}

/// What became of one repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Cloned now (and on its work branch).
    Cloned,
    /// Already there (a wake, or a second start): left as it is.
    Present,
    /// Not cloned, and why.
    Failed(String),
}

/// One repo's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoResult {
    pub plan: RepoPlan,
    pub outcome: Outcome,
    /// The issue, read or not (`None`: no issue, or the seed was already written).
    pub issue: Option<Result<Issue, String>>,
}

/// What [`prepare`] did: each repo's result and the first prompt, if issues seeded one now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub repos: Vec<RepoResult>,
    pub seed: Option<String>,
}

impl Prepared {
    /// `repos.json`: each repo with `status` `cloned`, `present` or `failed` (and `reason`).
    pub fn report(&self) -> Value {
        let repos: Vec<Value> = self
            .repos
            .iter()
            .map(|r| {
                let mut out = json!({ "repo": r.plan.repo, "dir": r.plan.dir });
                let (status, reason) = match &r.outcome {
                    Outcome::Cloned => ("cloned", None),
                    Outcome::Present => ("present", None),
                    Outcome::Failed(reason) => ("failed", Some(reason)),
                };
                out["status"] = json!(status);
                if let Some(reason) = reason {
                    out["reason"] = json!(reason);
                }
                if let Some(issue) = &r.issue {
                    out["issue"] = match issue {
                        Ok(issue) => json!({ "number": r.plan.issue, "title": issue.title }),
                        Err(reason) => json!({ "number": r.plan.issue, "error": reason }),
                    };
                }
                out
            })
            .collect();
        json!({ "repos": repos })
    }
}

/// The URL a repo is cloned from. It never holds a credential.
pub fn clone_url(repo: &str) -> String {
    format!("https://github.com/{repo}.git")
}

/// The git arguments of a clone: no credential helper, the branch if given, `--` before the URL.
pub fn clone_args(entry: &RepoPlan, dest: &Path) -> Vec<String> {
    let mut args = vec![
        "-c".to_owned(),
        "credential.helper=".to_owned(),
        "clone".to_owned(),
    ];
    if let Some(branch) = &entry.branch {
        args.extend(["--branch".to_owned(), branch.clone()]);
    }
    args.extend([
        "--".to_owned(),
        clone_url(&entry.repo),
        dest.display().to_string(),
    ]);
    args
}

/// The git arguments that put a fresh clone on its work branch.
pub fn checkout_args(entry: &RepoPlan, dest: &Path) -> Vec<String> {
    vec![
        "-C".to_owned(),
        dest.display().to_string(),
        "checkout".to_owned(),
        "-B".to_owned(),
        entry.work_branch.clone(),
    ]
}

/// Puts a clone that came with a fork's files on this workspace's own work branch, made from where
/// the clone stands (`git checkout -b`, which keeps uncommitted changes). A clone that has the
/// branch is left alone, on whatever branch it is: a wake must not move an agent's checkout.
fn own_branch(entry: &RepoPlan, dest: &Path, git: &impl Git) -> Result<(), String> {
    let at = |rest: &[&str]| -> Vec<String> {
        let mut args = vec!["-C".to_owned(), dest.display().to_string()];
        args.extend(rest.iter().map(|a| (*a).to_owned()));
        args
    };
    let own = format!("refs/heads/{}", entry.work_branch);
    if git
        .read(&at(&["rev-parse", "--verify", "--quiet", &own]))
        .is_ok()
    {
        return Ok(());
    }
    git.run(&at(&["checkout", "-b", &entry.work_branch]))
}

/// The plan as it holds now: on the work branch the task brought, if it brought one ([`settle`]). A
/// plan with another branch than the one that gave way (a copy of this workspace has its own) stays
/// as it is.
pub fn planned(meta: &Path, mut plan: Vec<RepoPlan>) -> Vec<RepoPlan> {
    let kept = std::fs::read_to_string(meta.join(WORK_BRANCH_FILE)).unwrap_or_default();
    for entry in &mut plan {
        let own = kept
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(was, is)| *was == entry.work_branch && safe_branch(is));
        if let Some((_, is)) = own {
            entry.work_branch = is.to_owned();
        }
    }
    plan
}

/// M7-020: the task of a workspace that was started ahead of it is here, and its work branch is
/// `branch`. Each clone (nobody has touched it yet) is fetched and put on that branch from the newest
/// commit of the branch it was cloned from: the person may have typed for a while, and somebody may
/// have pushed. A fetch that fails leaves it where it stands. `plan` is the plan the clones were made
/// with. Never fails: a clone that can't be moved is left for the pull request flow to explain.
pub fn settle(root: &Path, meta: &Path, plan: &[RepoPlan], branch: &str, git: &impl Git) {
    if !safe_branch(branch) {
        tracing::warn!("the task's work branch is not a safe branch name; keeping the clone's");
        return;
    }
    for entry in plan {
        let dest = root.join(&entry.dir);
        if entry_problem(entry).is_some()
            || entry.work_branch == branch
            || !dest.join(".git").exists()
        {
            continue;
        }
        let at = |rest: &[&str]| -> Vec<String> {
            let mut args = vec!["-C".to_owned(), dest.display().to_string()];
            args.extend(rest.iter().map(|a| (*a).to_owned()));
            args
        };
        let base = entry
            .branch
            .as_ref()
            .map_or_else(|| "origin/HEAD".to_owned(), |b| format!("origin/{b}"));
        let moved = git
            .run(&at(&[
                "-c",
                "credential.helper=",
                "fetch",
                "--quiet",
                "origin",
            ]))
            .and_then(|()| git.run(&at(&["checkout", "--no-track", "-B", branch, &base])))
            .or_else(|error| {
                tracing::warn!(%error, dir = %entry.dir, "the clone stays at the commit it has");
                git.run(&at(&["checkout", "-B", branch]))
            });
        match moved {
            Ok(()) => {
                let _ = git.run(&at(&["branch", "-D", &entry.work_branch]));
            }
            Err(error) => {
                tracing::warn!(%error, dir = %entry.dir, "could not put a clone on the task's work branch");
            }
        }
    }
    let mut kept = String::new();
    for entry in plan {
        let _ = writeln!(kept, "{} {branch}", entry.work_branch);
    }
    let kept = std::fs::create_dir_all(meta)
        .and_then(|()| std::fs::write(meta.join(WORK_BRANCH_FILE), kept));
    if let Err(error) = kept {
        tracing::warn!(%error, "could not keep the task's work branch");
    }
    // The first prompt from the issues names the branch.
    let seed_path = meta.join(SEED_FILE);
    if let (Ok(seed), Some(first)) = (std::fs::read_to_string(&seed_path), plan.first())
        && seed.contains(&first.work_branch)
    {
        let _ = std::fs::write(&seed_path, seed.replace(&first.work_branch, branch));
    }
}

/// [`settle`] on a thread of its own, with the plan in the environment. The answer opens when it is
/// done, and is open already when there is nothing to do. `done` runs before it opens, whatever came
/// of it.
pub fn settle_from_env(
    root: PathBuf,
    meta: PathBuf,
    run_as: Option<String>,
    branch: String,
    done: impl FnOnce() + Send + 'static,
) -> Readiness {
    let Some(Ok(plan)) = plan_from_env(|name| std::env::var(name).ok()) else {
        done();
        return Readiness::ready();
    };
    let (signal, readiness) = Readiness::pending();
    let started = std::thread::Builder::new()
        .name("repo-settle".to_owned())
        .spawn(move || {
            let _open_when_done = signal;
            settle(&root, &meta, &plan, &branch, &CommandGit { run_as });
            done();
        });
    if let Err(error) = started {
        tracing::warn!(%error, "could not start moving the clones to the task's branch");
    }
    readiness
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// The first prompt from the repos' issues: each issue's title, link, where its repo is and its
/// text. `root` is the workspace root the repos are cloned under.
pub fn seed_prompt(root: &Path, issues: &[(&RepoPlan, &Result<Issue, String>, bool)]) -> String {
    let mut out = String::from(if issues.len() == 1 {
        "Work on this GitHub issue.\n"
    } else {
        "Work on these GitHub issues.\n"
    });
    for (plan, issue, cloned) in issues {
        let number = plan.issue.unwrap_or_default();
        let place = root.join(&plan.dir);
        out.push('\n');
        match issue {
            Ok(issue) => {
                let _ = writeln!(out, "## {}#{number}: {}", plan.repo, issue.title.trim());
                let _ = writeln!(out, "{}", issue.html_url);
            }
            Err(reason) => {
                let _ = writeln!(
                    out,
                    "## {}#{number} (its text could not be read: {reason})",
                    plan.repo
                );
                let _ = writeln!(out, "https://github.com/{}/issues/{number}", plan.repo);
            }
        }
        if *cloned {
            let _ = writeln!(
                out,
                "The repo is cloned in {} on branch {}.",
                place.display(),
                plan.work_branch
            );
        } else {
            let _ = writeln!(
                out,
                "Laelaps could not clone this repo, so it is not in the workspace."
            );
        }
        if let Ok(issue) = issue {
            let body = issue.body.trim();
            if !body.is_empty() {
                let _ = write!(out, "\n{}\n", clip(body, BODY_MAX_CHARS));
            }
        }
    }
    out
}

/// The note for the first prompt when repos could not be cloned: each repo and why, and that the
/// agent says so to the person first. `failures` is `(repo, reason)`; the reasons are scrubbed
/// to one short line ([`pr::failure_reason`]).
pub fn clone_failures_note(failures: &[(&str, &str)]) -> String {
    let mut out = String::from(
        "Laelaps could not clone these repos, so they are not in this workspace. Start your \
         answer by telling the person which repo is missing and why, before anything else.\n",
    );
    for (repo, reason) in failures {
        let _ = writeln!(out, "- {repo}: {}", pr::failure_reason(reason));
    }
    out
}

/// Dec 30: the repo whose clone failed into the workspace folder `dir` (the report's `dir`), and
/// why, in the words [`failed_clones`] uses. `None` when that folder's repo was cloned, or the
/// report has no such folder.
pub fn failed_clone_at(meta: &Path, dir: &str) -> Option<(String, String)> {
    let bytes = std::fs::read(meta.join(REPORT_FILE)).ok()?;
    let report: Value = serde_json::from_slice(&bytes).ok()?;
    report["repos"].as_array()?.iter().find_map(|r| {
        (r["status"] == "failed" && r["dir"].as_str() == Some(dir)).then(|| {
            (
                r["repo"].as_str().unwrap_or(dir).to_owned(),
                pr::failure_reason(r["reason"].as_str().unwrap_or_default()),
            )
        })
    })
}

/// The repos `repos.json` under `meta` says could not be cloned: `(repo, reason)`, the reason
/// scrubbed to one short line. Empty when there is no report or nothing failed.
pub fn failed_clones(meta: &Path) -> Vec<(String, String)> {
    let Ok(bytes) = std::fs::read(meta.join(REPORT_FILE)) else {
        return Vec::new();
    };
    let report: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    report["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["status"] == "failed")
        .filter_map(|r| {
            let repo = r["repo"].as_str()?.to_owned();
            let reason = pr::failure_reason(r["reason"].as_str().unwrap_or_default());
            Some((repo, reason))
        })
        .collect()
}

/// Clones the planned repos under `root` and writes `repos.json` (and `seed.md`, once) under
/// `meta`. Never fails: a repo that cannot be cloned is recorded and the rest go on.
pub fn prepare(
    root: &Path,
    meta: &Path,
    plan: &[RepoPlan],
    git: &impl Git,
    issues: &impl Issues,
) -> Prepared {
    let seed_path = meta.join(SEED_FILE);
    let seeded = seed_path.exists();
    let mut results = Vec::with_capacity(plan.len());
    for entry in plan {
        let outcome = match entry_problem(entry) {
            Some(problem) => Outcome::Failed(problem.to_owned()),
            None => {
                let dest = root.join(&entry.dir);
                if dest.join(".git").exists() {
                    if let Err(error) = own_branch(entry, &dest, git) {
                        tracing::warn!(%error, dir = %entry.dir, "could not put a clone on its work branch");
                    }
                    Outcome::Present
                } else {
                    git.run(&clone_args(entry, &dest))
                        .and_then(|()| git.run(&checkout_args(entry, &dest)))
                        .map_or_else(Outcome::Failed, |()| Outcome::Cloned)
                }
            }
        };
        let issue = match entry.issue {
            Some(number) if !seeded && entry_problem(entry).is_none() => {
                Some(issues.issue(&entry.repo, number))
            }
            _ => None,
        };
        results.push(RepoResult {
            plan: entry.clone(),
            outcome,
            issue,
        });
    }
    let with_issues: Vec<(&RepoPlan, &Result<Issue, String>, bool)> = results
        .iter()
        .filter_map(|r| {
            let cloned = !matches!(r.outcome, Outcome::Failed(_));
            r.issue.as_ref().map(|issue| (&r.plan, issue, cloned))
        })
        .collect();
    // Dec 29: a repo that could not be cloned was never explained. The first prompt says so,
    // once, like the issues (the same seed), and the runner tells the person.
    let failures: Vec<(&str, &str)> = results
        .iter()
        .filter_map(|r| match &r.outcome {
            Outcome::Failed(reason) if !seeded => Some((r.plan.repo.as_str(), reason.as_str())),
            _ => None,
        })
        .collect();
    let parts: Vec<String> = [
        (!failures.is_empty()).then(|| clone_failures_note(&failures)),
        (!with_issues.is_empty()).then(|| seed_prompt(root, &with_issues)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let seed = (!parts.is_empty()).then(|| parts.join("\n"));
    let prepared = Prepared {
        repos: results,
        seed,
    };
    if let Err(error) = write_meta(meta, &prepared) {
        tracing::warn!(%error, "could not write the repo report");
    }
    prepared
}

fn write_meta(meta: &Path, prepared: &Prepared) -> std::io::Result<()> {
    std::fs::create_dir_all(meta)?;
    if let Some(seed) = &prepared.seed {
        std::fs::write(meta.join(SEED_FILE), seed)?;
    }
    let report = serde_json::to_vec_pretty(&prepared.report()).unwrap_or_default();
    std::fs::write(meta.join(REPORT_FILE), report)
}

/// Git through `std::process::Command`, as `run_as` (`sudo -n -E -H -u <user> --`) when given:
/// in the sandbox the harness user owns `/workspace`. No prompt, no credential helper, no
/// askpass; the machine credential is removed from its env in case it came back.
#[derive(Debug, Clone, Default)]
pub struct CommandGit {
    pub run_as: Option<String>,
}

impl Git for CommandGit {
    fn run(&self, args: &[String]) -> Result<(), String> {
        self.exec(args, false).map(drop)
    }

    fn read(&self, args: &[String]) -> Result<String, String> {
        self.exec(args, true)
    }
}

impl CommandGit {
    fn exec(&self, args: &[String], capture: bool) -> Result<String, String> {
        let mut command = match &self.run_as {
            Some(user) => {
                let mut c = Command::new("sudo");
                c.args(["-n", "-E", "-H", "-u", user, "--", "git"]);
                c
            }
            None => Command::new("git"),
        };
        let output = command
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env_remove("SM_MACHINE_CREDENTIAL")
            .stdin(Stdio::null())
            .stdout(if capture {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("git did not run: {e}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(clip(git_failure_line(&stderr), REASON_MAX_CHARS))
    }
}

/// The line of git's stderr that says why it failed: the remote's refusal of a push
/// (`! [remote rejected] … (reason)`) when there is one, since the last line is only "failed to
/// push some refs" (Dec 27: a push GitHub refused for a CI file showed no reason); otherwise the
/// last line.
pub fn git_failure_line(stderr: &str) -> &str {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines
        .iter()
        .find(|l| l.contains("[remote rejected]") || l.contains("[rejected]"))
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("git failed")
}

/// Issues from `api.github.com` with the runner's HTTP client, trusting the CA in
/// `SSL_CERT_FILE` too (the outbound handler's, which terminates the sandbox's HTTPS). It sends
/// no credential: the outbound handler adds the token for the chosen repos.
pub struct GithubIssues {
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}

impl GithubIssues {
    pub fn new(ca_file: Option<&Path>) -> Result<Self, String> {
        let mut builder = reqwest::Client::builder()
            .user_agent("laelaps-runner")
            .timeout(std::time::Duration::from_secs(20));
        // The CA file exists only while the outbound handler is on; without it the public roots do.
        if let Some(path) = ca_file.filter(|p| p.exists()) {
            let pem = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            for cert in reqwest::Certificate::from_pem_bundle(&pem).map_err(|e| e.to_string())? {
                builder = builder.add_root_certificate(cert);
            }
        }
        let client = builder.build().map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client, runtime })
    }
}

impl GithubIssues {
    /// One call to `https://api.github.com/repos/<repo><path>`, with a JSON body when given;
    /// the answer's JSON. No credential of its own: the outbound handler adds it.
    pub(crate) fn call(
        &self,
        method: reqwest::Method,
        repo: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let url = format!("https://api.github.com/repos/{repo}{path}");
        self.runtime.block_on(async {
            let mut request = self
                .client
                .request(method, &url)
                .header("accept", "application/vnd.github+json")
                .query(query);
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request
                .send()
                .await
                .map_err(|e| format!("GitHub could not be reached: {e}"))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("GitHub answered {status}"));
            }
            response.json().await.map_err(|e| e.to_string())
        })
    }
}

impl Issues for GithubIssues {
    fn issue(&self, repo: &str, number: u32) -> Result<Issue, String> {
        let value = self.call(
            reqwest::Method::GET,
            repo,
            &format!("/issues/{number}"),
            &[],
            None,
        )?;
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        Ok(Issue {
            title: text("title"),
            body: text("body"),
            html_url: text("html_url"),
        })
    }
}

/// Whether the repos are prepared (M4-007b): the runner holds a workspace's first prompts until
/// they are, so the agent never starts in a half-cloned `/workspace`. Cloned freely; every copy
/// sees the same gate.
#[derive(Debug, Clone)]
pub struct Readiness(tokio::sync::watch::Receiver<bool>);

/// Opens its [`Readiness`] when it is dropped: when [`prepare`] returns, and also if it panics.
#[derive(Debug)]
pub struct ReadySignal(tokio::sync::watch::Sender<bool>);

impl Drop for ReadySignal {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

impl Readiness {
    /// Open already: there is nothing to prepare.
    pub fn ready() -> Self {
        Self(tokio::sync::watch::channel(true).1)
    }

    /// Closed until the signal is dropped.
    pub fn pending() -> (ReadySignal, Self) {
        let (tx, rx) = tokio::sync::watch::channel(false);
        (ReadySignal(tx), Self(rx))
    }

    pub fn is_ready(&self) -> bool {
        *self.0.borrow()
    }

    /// Returns once the repos are prepared.
    pub async fn wait(&mut self) {
        // An error is a dropped signal, which opened the gate first.
        let _ = self.0.wait_for(|ready| *ready).await;
    }
}

/// The launch thread the hub named in [`LAUNCH_THREAD_ENV`], read through `var`: a thread id
/// (`protocol::turn_event::is_valid_id`), else none.
pub fn launch_thread_from_env(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    var(LAUNCH_THREAD_ENV).filter(|id| protocol::turn_event::is_valid_id(id))
}

/// The issue seed for the first prompt of `thread_id`'s task `task_id` (M4-007b), from
/// `<meta>/seed.md`: given to the first task that asks, recorded in `<meta>/seed.used` (which the
/// sleep backup keeps), and never to another. The same task asking again (its `dispatch`
/// delivered again after a restart) gets it again, so its prompt is the same text as the first
/// time and the seed is never put in twice. `None`: no seed, or it went to another task.
pub fn take_seed(meta: &Path, thread_id: &str, task_id: &str) -> Option<String> {
    let seed = std::fs::read_to_string(meta.join(SEED_FILE))
        .ok()
        .filter(|seed| !seed.trim().is_empty())?;
    let used_path = meta.join(SEED_USED_FILE);
    let this = json!({ "thread_id": thread_id, "task_id": task_id });
    match std::fs::read(&used_path) {
        Ok(bytes) => {
            let used: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (used == this).then_some(seed)
        }
        Err(_) => match std::fs::write(&used_path, this.to_string()) {
            Ok(()) => Some(seed),
            Err(error) => {
                // Without the record a later prompt could get it again: give it to none.
                tracing::warn!(%error, "could not record the seed's use; leaving it out");
                None
            }
        },
    }
}

/// Reads the plan from the environment and prepares it on a thread of its own, so the runner's
/// tunnel does not wait for the clones. `root` is the workspace, `meta` where the report and
/// seed go, `run_as` the user git runs as. The answer opens when the clones are done; it is open
/// already when there is no plan (or it could not be read or started).
pub fn spawn_from_env(root: PathBuf, meta: PathBuf, run_as: Option<String>) -> Readiness {
    let plan = match plan_from_env(|name| std::env::var(name).ok()) {
        None => return Readiness::ready(),
        Some(Ok(plan)) => plan,
        Some(Err(error)) => {
            tracing::warn!(%error, "ignoring the repo plan");
            return Readiness::ready();
        }
    };
    let ca = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    let (signal, readiness) = Readiness::pending();
    let started = std::thread::Builder::new()
        .name("repo-prepare".to_owned())
        .spawn(move || {
            let _open_when_done = signal;
            let plan = planned(&meta, plan);
            let issues = GithubIssues::new(ca.as_deref());
            let git = CommandGit { run_as };
            let prepared = match &issues {
                Ok(issues) => prepare(&root, &meta, &plan, &git, issues),
                Err(error) => prepare(&root, &meta, &plan, &git, &Unreadable(error.clone())),
            };
            for repo in &prepared.repos {
                match &repo.outcome {
                    Outcome::Failed(reason) => {
                        tracing::warn!(repo = %repo.plan.repo, %reason, "repo not cloned")
                    }
                    outcome => tracing::info!(repo = %repo.plan.repo, ?outcome, "repo ready"),
                }
            }
        });
    match started {
        Ok(_) => readiness,
        Err(error) => {
            tracing::warn!(%error, "could not start the repo clone");
            Readiness::ready()
        }
    }
}

/// Issues when no HTTP client could be built: every read fails with the reason.
struct Unreadable(String);

impl Issues for Unreadable {
    fn issue(&self, _repo: &str, _number: u32) -> Result<Issue, String> {
        Err(self.0.clone())
    }
}

pub mod instructions;
pub mod pr;

#[cfg(test)]
mod tests;
