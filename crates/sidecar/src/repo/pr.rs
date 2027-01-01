//! M6-001: one draft pull request per repo whose tree changed, when a task settles.
//!
//! [`publish`] runs in the sandbox after a run finishes successfully, for each planned repo whose
//! directory is a clone (`SM_REPOS`, [`super::RepoPlan`]):
//!
//! 1. The clone must be on its work branch (an agent that switched branches is reported, not
//!    pushed).
//! 2. A dirty tree (`git status --porcelain`) is committed as the agent: `git add -A`, then
//!    `git commit` with [`AUTHOR_NAME`] and [`AUTHOR_EMAIL`] given by `-c`, and the task's title
//!    (else `Laelaps: <work_branch>`) as the message.
//! 3. A branch with no commits ahead of its base (the chosen branch, else the clone's default
//!    branch `origin/HEAD`) has nothing to review: no push, no pull request. Nor has a fork's
//!    (M4-013a) whose commits are all its source's, already pushed there.
//! 4. Commits not on any `origin` ref are pushed: `git push -u origin <work_branch>`, with no
//!    credential helper, prompt or credential in the URL, arguments or environment. The
//!    Workspace DO's outbound handler adds the GitHub token at the edge for the chosen repos only.
//! 5. An open pull request for `<owner>:<work_branch>` means push only. Otherwise a draft one is
//!    opened (`POST /repos/<repo>/pulls`, `draft: true`) against the base.
//!
//! When this run opened a pull request and the task has more than one, every body is set again
//! so each names the task and links the others. A repo that fails is recorded and the rest go
//! on. `<meta>/prs.json` records each repo's result. Nothing is merged, approved, deleted or
//! force-pushed.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::{Git, GithubIssues, RepoPlan, clip, entry_problem};

/// The file the results are written to, under the meta directory.
pub const PRS_FILE: &str = "prs.json";
/// The commit author of the agent's work.
pub const AUTHOR_NAME: &str = "Laelaps agent";
/// The commit email of the agent's work (`.invalid`: it reaches nobody).
pub const AUTHOR_EMAIL: &str = "agent@laelaps.invalid";
const TITLE_MAX_CHARS: usize = 200;
/// Longest reason a `pr_failed` event carries ([`failure_reason`]), in characters.
pub const FAILURE_REASON_MAX_CHARS: usize = 200;

/// A pull request on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    /// `https://github.com/<repo>/pull/<number>`.
    pub url: String,
    pub draft: bool,
}

/// A pull request to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPull<'a> {
    pub title: &'a str,
    /// The work branch (same repo).
    pub head: &'a str,
    pub base: &'a str,
    pub body: &'a str,
}

/// The GitHub REST calls the flow makes, all under `/repos/<repo>/`. The real one is
/// [`GithubIssues`]; tests use a fake.
pub trait GithubApi {
    /// `GET /repos/<repo>`: its default branch (used when the clone has no `origin/HEAD`).
    fn default_branch(&self, repo: &str) -> Result<String, String>;
    /// `GET /repos/<repo>/pulls?head=<owner>:<branch>&state=open`: the first open one.
    fn open_pull(&self, repo: &str, head: &str) -> Result<Option<PullRequest>, String>;
    /// `POST /repos/<repo>/pulls` with `draft: true`.
    fn create_pull(&self, repo: &str, pull: &NewPull<'_>) -> Result<PullRequest, String>;
    /// `PATCH /repos/<repo>/pulls/<number>` with a new body.
    fn set_body(&self, repo: &str, number: u64, body: &str) -> Result<(), String>;
    /// `GET /repos/<repo>`: whether it is private. `None` when GitHub doesn't say; the flow then
    /// takes it for public (Dec 29).
    fn private(&self, _repo: &str) -> Option<bool> {
        None
    }
}

/// The task the work belongs to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskRef {
    pub thread_id: String,
    pub task_id: Option<String>,
    /// The task's title, when the runner knows it.
    pub title: Option<String>,
    /// The first line of what the person asked (Dec 29). Only a private repo's pull request
    /// uses it: on a public one the ask would become public.
    pub ask: Option<String>,
    /// The agent's last message of the run (Dec 29): the pull request's title and text.
    pub answer: Option<String>,
}

/// What became of one repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrOutcome {
    /// No clone there (it failed, or the plan changed): nothing done.
    Absent,
    /// Nothing ahead of the base: no push, no pull request.
    Unchanged,
    /// A draft pull request was opened now.
    Opened(PullRequest),
    /// One was already open; `pushed` when new commits went up.
    Existing { pull: PullRequest, pushed: bool },
    /// Something failed, and why.
    Failed(String),
}

/// One repo's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrResult {
    pub plan: RepoPlan,
    pub outcome: PrOutcome,
    /// Why the body that links the others could not be set, if it could not.
    pub link_error: Option<String>,
    /// M4-014e: instruction files the agent changed with no yes from the person.
    pub held: Held,
}

/// M4-014e: the changes to AGENTS.md or CLAUDE.md in one repo that the person did not allow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// Changed in the tree and left out of the task's commit (still in the clone).
    pub left_out: Vec<String>,
    /// Already in commits the agent made itself, past the commit check: pushed, and flagged.
    pub committed: Vec<String>,
}

impl Held {
    pub fn is_empty(&self) -> bool {
        self.left_out.is_empty() && self.committed.is_empty()
    }
}

/// What the flow asks git about the tree. Jan 1 (real-model run): plain `--porcelain` shows a new
/// folder as one line, `notes/`, not the files in it. The pull request's title became "Add notes/",
/// and an AGENTS.md or CLAUDE.md inside a new folder was never seen by the check that keeps one with
/// no yes out of the commit (it went up, only flagged). Every new file is listed on its own.
pub(crate) const STATUS: &[&str] = &["status", "--porcelain", "--untracked-files=all"];

/// The paths in `git status --porcelain` output (a rename's new name).
/// The runner's folder in a workspace or repo, where attached files are written.
const SM_DIR: &str = ".sm";

/// Whether a repo path is under [`SM_DIR`].
fn in_sm(path: &str) -> bool {
    path == SM_DIR || path.starts_with(".sm/")
}

fn status_paths(status: &str) -> Vec<String> {
    status
        .lines()
        .filter(|line| line.len() > 3)
        .map(|line| {
            let path = &line[3..];
            path.rsplit(" -> ")
                .next()
                .unwrap_or(path)
                .trim_matches('"')
                .to_owned()
        })
        .collect()
}

/// The instruction files among `paths` (relative to `dest`) whose content is not on the list:
/// `blob` gives each one's blob id (what is in the tree, or at `HEAD`; `-` when deleted).
fn unapproved(
    paths: &[String],
    dest: &Path,
    approvals: &Path,
    blob: impl Fn(&str) -> String,
) -> Vec<String> {
    paths
        .iter()
        .filter(|path| super::instructions::is_instruction_file(path))
        .filter(|path| {
            let at = super::instructions::absolute(path, dest);
            !super::instructions::allows(approvals, &at, &blob(path))
        })
        .cloned()
        .collect()
}

impl PrResult {
    /// The pull request of this repo, opened now or before.
    pub fn pull(&self) -> Option<&PullRequest> {
        match &self.outcome {
            PrOutcome::Opened(pull) | PrOutcome::Existing { pull, .. } => Some(pull),
            _ => None,
        }
    }
}

/// What [`publish`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub task: TaskRef,
    pub repos: Vec<PrResult>,
}

impl Published {
    /// The pull requests opened by this call, with their repos (what the hub is told of).
    pub fn opened(&self) -> impl Iterator<Item = (&RepoPlan, &PullRequest)> {
        self.repos.iter().filter_map(|r| match &r.outcome {
            PrOutcome::Opened(pull) => Some((&r.plan, pull)),
            _ => None,
        })
    }

    /// The repos whose flow failed in this call, with the recorded reason (what the hub is told
    /// of as `pr_failed`, through [`failure_reason`]).
    pub fn failed(&self) -> impl Iterator<Item = (&RepoPlan, &str)> {
        self.repos.iter().filter_map(|r| match &r.outcome {
            PrOutcome::Failed(reason) => Some((&r.plan, reason.as_str())),
            _ => None,
        })
    }

    /// The repos with nothing ahead of their base after this run: no push, no pull request.
    pub fn unchanged(&self) -> impl Iterator<Item = &RepoPlan> {
        self.repos
            .iter()
            .filter(|r| matches!(r.outcome, PrOutcome::Unchanged))
            .map(|r| &r.plan)
    }

    /// `prs.json`: the task and each repo with `status` (`opened`, `existing`, `unchanged`,
    /// `absent` or `failed`) and, for a pull request, `number`, `url` and `state`.
    pub fn report(&self) -> Value {
        let repos: Vec<Value> = self
            .repos
            .iter()
            .map(|r| {
                let mut out = json!({ "repo": r.plan.repo, "dir": r.plan.dir });
                let status = match &r.outcome {
                    PrOutcome::Absent => "absent",
                    PrOutcome::Unchanged => "unchanged",
                    PrOutcome::Opened(_) => "opened",
                    PrOutcome::Existing { pushed, .. } => {
                        out["pushed"] = json!(pushed);
                        "existing"
                    }
                    PrOutcome::Failed(reason) => {
                        out["reason"] = json!(reason);
                        "failed"
                    }
                };
                out["status"] = json!(status);
                if let Some(pull) = r.pull() {
                    out["number"] = json!(pull.number);
                    out["url"] = json!(pull.url);
                    out["state"] = json!(if pull.draft { "draft" } else { "open" });
                }
                if let Some(error) = &r.link_error {
                    out["link_error"] = json!(error);
                }
                out
            })
            .collect();
        json!({
            "thread_id": self.task.thread_id,
            "task_id": self.task.task_id,
            "repos": repos,
        })
    }
}

/// The reason a `pr_failed` event carries for `raw` (M1A-017a): its first non-blank line, with
/// every URL cut to its scheme and host (no user, password, path or query), every word shaped
/// like a token or key replaced by `[redacted]`, and at most [`FAILURE_REASON_MAX_CHARS`]
/// characters. Never empty.
/// Whether `raw` is GitHub refusing a push because it changes CI files (`.github/workflows/`)
/// and the token has no `workflows` permission.
pub fn is_workflow_refusal(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("without `workflows` permission")
        || lower.contains("without 'workflows' permission")
        || lower.contains("create or update workflow")
}

/// The plain reason for a push GitHub refused for a CI file ([`is_workflow_refusal`]).
pub const WORKFLOW_REFUSAL_REASON: &str = "GitHub doesn't let Laelaps change CI files \
    (.github/workflows) in this repository, so nothing was pushed";

pub fn failure_reason(raw: &str) -> String {
    if is_workflow_refusal(raw) {
        return WORKFLOW_REFUSAL_REASON.to_owned();
    }
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("the pull request flow failed");
    let words: Vec<String> = line.split_whitespace().map(scrub_word).collect();
    clip(&words.join(" "), FAILURE_REASON_MAX_CHARS)
}

/// Prefixes of credentials that must never leave the sandbox in a reason.
const SECRET_MARKERS: [&str; 10] = [
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "x-access-token",
    "sk-ant-",
    "smm_",
    "laelaps-borrowed:",
];

fn scrub_word(word: &str) -> String {
    let lower = word.to_ascii_lowercase();
    if SECRET_MARKERS.iter().any(|m| lower.contains(m)) || long_opaque(word) {
        return "[redacted]".to_owned();
    }
    let Some(at) = word.find("://") else {
        return word.to_owned();
    };
    let start = word[..at]
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
        .map_or(0, |i| i + 1);
    let rest = &word[at + 3..];
    let end = rest
        .find(|c: char| {
            matches!(
                c,
                '/' | '?' | '#' | '\'' | '"' | '`' | ')' | '>' | ',' | ';'
            )
        })
        .unwrap_or(rest.len());
    let host = rest[..end].rsplit('@').next().unwrap_or_default();
    format!("{}{}://{host}", &word[..start], &word[start..at])
}

/// A run of 32 or more letters, digits, `_` or `-` with both letters and digits: an opaque
/// token or key, whatever its prefix. Dec 30: unless it is words joined by `-` or `_`, each all
/// letters or all digits, like the branch `laelaps-no-such-branch-1798647708` ([`mixes_in_a_part`]).
fn long_opaque(word: &str) -> bool {
    word.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .any(|run| {
            run.len() >= 32
                && run.chars().any(|c| c.is_ascii_digit())
                && run.chars().any(|c| c.is_ascii_alphabetic())
                && mixes_in_a_part(run)
        })
}

/// Whether some part of `run` between separators (`-`, `_`, `.`, `/`, `+`) holds both letters and
/// digits. A key or token, random or hex, nearly always does; a name made of words and numbers
/// (a branch, a file, a package and its version) does not, so it is left as it is.
pub(crate) fn mixes_in_a_part(run: &str) -> bool {
    run.split(['-', '_', '.', '/', '+']).any(|part| {
        part.chars().any(|c| c.is_ascii_digit()) && part.chars().any(|c| c.is_ascii_alphabetic())
    })
}

fn dir_args(dest: &Path, rest: &[&str]) -> Vec<String> {
    let mut args = vec!["-C".to_owned(), dest.display().to_string()];
    args.extend(rest.iter().map(|a| (*a).to_owned()));
    args
}

/// The git arguments of the agent's commit: its identity given by `-c`, no signing.
pub fn commit_args(dest: &Path, message: &str) -> Vec<String> {
    dir_args(
        dest,
        &[
            "-c",
            &format!("user.name={AUTHOR_NAME}"),
            "-c",
            &format!("user.email={AUTHOR_EMAIL}"),
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    )
}

/// The git arguments of the push: no credential helper, `origin` and the work branch, never
/// `--force`.
pub fn push_args(dest: &Path, work_branch: &str) -> Vec<String> {
    dir_args(
        dest,
        &[
            "-c",
            "credential.helper=",
            "push",
            "-u",
            "origin",
            work_branch,
        ],
    )
}

/// The title of the commit and of the pull request.
pub fn title(task: &TaskRef, plan: &RepoPlan) -> String {
    title_for(task, plan, false, &[])
}

/// What became of a file the run changed, as `git status --porcelain` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    Added,
    Changed,
    Removed,
}

/// One changed file of the run: its path in the clone and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub change: FileChange,
}

/// The files in `git status --porcelain`, each with what became of it; `.sm/` and `left_out` not.
fn changed_files(status: &str, left_out: &[String]) -> Vec<ChangedFile> {
    status
        .lines()
        .filter(|line| line.len() > 3)
        .filter_map(|line| {
            let code = &line[..2];
            let path = status_paths(line).pop()?;
            if in_sm(&path) || left_out.contains(&path) {
                return None;
            }
            let change = if code == "??" || code.contains('A') {
                FileChange::Added
            } else if code.contains('D') {
                FileChange::Removed
            } else {
                FileChange::Changed
            };
            Some(ChangedFile { path, change })
        })
        .collect()
}

/// A title that says which files changed (Jan 1): "Add notes.md", "Change src/a.rs and src/b.rs",
/// "Change 4 files in src". It shows nothing the pull request's own diff does not, so a public repo
/// may have it. `None` when no file changed.
fn files_title(files: &[ChangedFile]) -> Option<String> {
    let verb = |c: FileChange| match c {
        FileChange::Added => "Add",
        FileChange::Changed => "Change",
        FileChange::Removed => "Remove",
    };
    let name = |f: &ChangedFile| {
        if f.path.chars().count() <= 48 {
            f.path.clone()
        } else {
            f.path.rsplit('/').next().unwrap_or(&f.path).to_owned()
        }
    };
    let title = match files {
        [] => return None,
        [one] => format!("{} {}", verb(one.change), name(one)),
        [a, b] if a.change == b.change => format!("{} {} and {}", verb(a.change), name(a), name(b)),
        [a, b] => format!(
            "{} {}, {} {}",
            verb(a.change),
            name(a),
            verb(b.change).to_lowercase(),
            name(b)
        ),
        many => {
            let all = |c: FileChange| many.iter().all(|f| f.change == c);
            let verb = if all(FileChange::Added) {
                "Add"
            } else if all(FileChange::Removed) {
                "Remove"
            } else {
                "Change"
            };
            let dirs: Vec<Vec<&str>> = many
                .iter()
                .map(|f| {
                    let mut parts: Vec<&str> = f.path.split('/').collect();
                    parts.pop();
                    parts
                })
                .collect();
            let mut common: Vec<&str> = dirs[0].clone();
            for d in &dirs[1..] {
                let same = common.iter().zip(d).take_while(|(x, y)| x == y).count();
                common.truncate(same);
            }
            let within = common.join("/");
            if within.is_empty() || within.chars().count() > 40 {
                format!("{verb} {} files", many.len())
            } else {
                format!("{verb} {} files in {within}", many.len())
            }
        }
    };
    if title.chars().count() > SHORT_TITLE_CHARS {
        return Some(format!("Change {} files", files.len()));
    }
    Some(title)
}

/// Whether a line only says the work is done ("All four steps are done."), which tells a reader of
/// a list of pull requests nothing about the change (Jan 1 live run).
fn only_says_done(line: &str) -> bool {
    const SAID: &[&str] = &["done", "finished", "complete", "completed", "ready"];
    const AROUND: &[&str] = &[
        "all",
        "everything",
        "is",
        "are",
        "the",
        "task",
        "tasks",
        "work",
        "steps",
        "step",
        "points",
        "now",
        "i",
        "am",
        "have",
        "ve",
        "m",
        "it",
        "s",
        "of",
        "them",
        "and",
        "has",
        "been",
        "that",
        "this",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "just",
        "here",
        "we",
        "re",
    ];
    let words: Vec<String> = line
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    !words.is_empty()
        && words.iter().any(|w| SAID.contains(&w.as_str()))
        && words.iter().all(|w| {
            SAID.contains(&w.as_str())
                || AROUND.contains(&w.as_str())
                || w.chars().all(|c| c.is_ascii_digit())
        })
}

/// About the length of a pull request title people read in a list.
const SHORT_TITLE_CHARS: usize = 70;
/// What a pull request's text keeps of the agent's answer.
const ANSWER_LINES: usize = 6;
const ANSWER_CHARS: usize = 700;
/// When neither the answer nor the ask gives a title.
pub const PLAIN_TITLE: &str = "Changes from a Laelaps task";

/// The title (Dec 29): the task's own title; else the first line of the agent's answer when it
/// is short and plain and says more than that the work is done; else (Jan 1) which files changed;
/// else, in a private repo, the first line of the ask, cut at a word; else a plain one. A build of an idea in a private repo is what was asked for, `Build "…" from brief 1`, whatever
/// the agent said last (APP-007). Never a branch name or an id. Credentials are scrubbed, an `@name` pings nobody and
/// `Fixes #12` closes nothing. In a repo that is not known to be private, a build of an idea gives its
/// brief's number alone (APP-001).
pub fn title_for(task: &TaskRef, plan: &RepoPlan, private: bool, files: &[ChangedFile]) -> String {
    if let Some(brief) = plan.brief.filter(|_| !private) {
        return format!("Build {brief} from Laelaps");
    }
    let given = task
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .and_then(|t| t.lines().next());
    if let Some(t) = given {
        return harmless(&clip(t, TITLE_MAX_CHARS));
    }
    let answer = task.answer.as_deref().filter(|_| plan.brief.is_none());
    let answer = answer.and_then(first_plain_line);
    if let Some(line) =
        answer.filter(|l| l.chars().count() <= SHORT_TITLE_CHARS && !only_says_done(l))
    {
        return harmless(&line);
    }
    if let Some(line) = files_title(files) {
        return harmless(&line);
    }
    let ask = private
        .then_some(task.ask.as_deref())
        .flatten()
        .and_then(first_plain_line);
    if let Some(line) = ask {
        return harmless(&cut_at_word(&line, SHORT_TITLE_CHARS));
    }
    PLAIN_TITLE.to_owned()
}

/// A line's text without list marks, headings, quotes or emphasis, when it holds no code.
fn first_plain_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.starts_with("```") || line.contains('`') {
        return None;
    }
    let line = line
        .trim_start_matches(['#', '>', '-', '*', '+', ' '])
        .replace("**", "")
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_owned();
    (line.chars().count() >= 3).then_some(line)
}

fn cut_at_word(line: &str, max: usize) -> String {
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let cut: String = line.chars().take(max).collect();
    let at = cut
        .rfind(' ')
        .filter(|at| *at > max / 2)
        .unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

/// Text from the agent made safe for GitHub (Dec 29): credentials scrubbed as in a failure
/// reason, an `@name` broken so it pings nobody, and a closing keyword's `#12` broken so the
/// draft closes no issue.
pub fn harmless(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let words: Vec<String> = line
            .split(' ')
            .map(|w| {
                if w.is_empty() {
                    String::new()
                } else {
                    scrub_word(w)
                }
            })
            .collect();
        out.push_str(&words.join(" "));
    }
    // A word joiner after `@` and `#`: GitHub then links and notifies nothing.
    out.replace('@', "@\u{2060}").replace('#', "#\u{2060}")
}

/// A pull request's body: the task, then the other pull requests of the task, if any. Without the
/// answer where the title says nothing of an idea either ([`title_for`]).
pub fn body(
    task: &TaskRef,
    plan: &RepoPlan,
    private: bool,
    others: &[(&str, &PullRequest)],
) -> String {
    let mut out = String::new();
    let answer = task.answer.as_deref();
    if let Some(answer) = answer.filter(|_| private || plan.brief.is_none()) {
        let kept: Vec<&str> = answer
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .take(ANSWER_LINES)
            .collect();
        if !kept.is_empty() {
            out.push_str(&harmless(&clip(&kept.join("\n"), ANSWER_CHARS)));
            out.push_str("\n\n");
        }
    }
    out.push_str("This draft was opened by Laelaps: review it before marking it ready.\n");
    if !others.is_empty() {
        out.push_str("\nThe same task changed these repos too:\n");
        for (repo, pull) in others {
            let _ = writeln!(out, "- {repo}#{}: {}", pull.number, pull.url);
        }
    }
    out
}

fn count(git: &impl Git, args: &[String]) -> Result<u64, String> {
    let text = git.read(args)?;
    text.trim()
        .parse()
        .map_err(|_| format!("git printed {:?}, not a count", clip(text.trim(), 40)))
}

/// The branch a pull request goes into: the chosen one, else the clone's default branch
/// (`origin/HEAD`), else GitHub's.
fn base_branch(
    plan: &RepoPlan,
    dest: &Path,
    git: &impl Git,
    api: &impl GithubApi,
) -> Result<String, String> {
    if let Some(branch) = &plan.branch {
        return Ok(branch.clone());
    }
    let local = git
        .read(&dir_args(
            dest,
            &["rev-parse", "--abbrev-ref", "origin/HEAD"],
        ))
        .ok()
        .and_then(|text| text.trim().strip_prefix("origin/").map(str::to_owned))
        .filter(|b| !b.is_empty());
    match local {
        Some(branch) => Ok(branch),
        None => api.default_branch(&plan.repo),
    }
}

/// Whether the clone's `HEAD` holds the same files as the base, freshly fetched as `base_ref`.
/// `false` when the fetch or the compare fails.
fn same_files_as_base(dest: &Path, base: &str, base_ref: &str, git: &impl Git) -> bool {
    if git
        .run(&dir_args(dest, &["fetch", "--quiet", "origin", base]))
        .is_err()
    {
        return false;
    }
    git.read(&dir_args(dest, &["diff", "--name-only", base_ref, "HEAD"]))
        .is_ok_and(|differs| differs.trim().is_empty())
}

fn one_repo(
    root: &Path,
    plan: &RepoPlan,
    task: &TaskRef,
    git: &impl Git,
    api: &impl GithubApi,
    approvals: &Path,
    held: &mut Held,
) -> Result<PrOutcome, String> {
    if let Some(problem) = entry_problem(plan) {
        return Err(problem.to_owned());
    }
    let dest = root.join(&plan.dir);
    if !dest.join(".git").exists() {
        return Ok(PrOutcome::Absent);
    }
    let head = git.read(&dir_args(&dest, &["rev-parse", "--abbrev-ref", "HEAD"]))?;
    if head.trim() != plan.work_branch {
        return Err(format!(
            "the clone is on {}, not its work branch {}",
            clip(head.trim(), 100),
            plan.work_branch
        ));
    }
    let private = api.private(&plan.repo) == Some(true);
    // Attached files live in `.sm/` (sidecar::bridge::files): kept out of git before anything is
    // staged, for a clone whose attachments came before that file was written there too.
    let sm = dest.join(SM_DIR);
    if sm.is_dir() && !sm.join(".gitignore").exists() {
        std::fs::write(sm.join(".gitignore"), crate::bridge::files::SM_GITIGNORE)
            .map_err(|error| format!("could not keep {SM_DIR}/ out of the commit: {error}"))?;
    }
    let status = git.read(&dir_args(&dest, STATUS))?;
    let changed: Vec<String> = status_paths(&status)
        .into_iter()
        .filter(|path| !in_sm(path))
        .collect();
    // M4-014e: an instruction file changed with no yes stays out of the commit, in the clone.
    held.left_out = unapproved(&changed, &dest, approvals, |path| {
        super::instructions::blob_on_disk(&dest.join(path))
    });
    let title = title_for(task, plan, private, &changed_files(&status, &held.left_out));
    if changed.iter().any(|path| !held.left_out.contains(path)) {
        git.run(&dir_args(&dest, &["add", "-A"]))?;
        // Never anything under `.sm/`, even where it was not ignored.
        if sm.exists() {
            git.run(&dir_args(&dest, &["reset", "-q", "--", SM_DIR]))?;
        }
        for path in &held.left_out {
            git.run(&dir_args(&dest, &["reset", "-q", "--", path]))?;
        }
        git.run(&commit_args(&dest, &title))?;
    }
    let base = base_branch(plan, &dest, git, api)?;
    let base_ref = format!("origin/{base}");
    let ahead = count(
        git,
        &dir_args(&dest, &["rev-list", "--count", "HEAD", "--not", &base_ref]),
    )?;
    if ahead == 0 {
        return Ok(PrOutcome::Unchanged);
    }
    // Dec 30 (sorting-visualizer): commits whose files all equal the base's (a branch whose work
    // went into the base as a squash merge, an empty commit, one undone by the next) leave
    // nothing to review. The base is fetched fresh first, since a stale copy would still differ,
    // and compared in the clone itself, file by file, so no list from GitHub can be cut short.
    // A fetch or a compare that fails proves nothing: the flow goes on as before.
    if same_files_as_base(&dest, &base, &base_ref, git) {
        return Ok(PrOutcome::Unchanged);
    }
    // The agent's own commits may hold one too (it can skip the commit check): flagged.
    let history = git.read(&dir_args(
        &dest,
        &["diff", "--name-only", &format!("{base_ref}...HEAD")],
    ))?;
    let in_history: Vec<String> = history.lines().map(str::to_owned).collect();
    held.committed = unapproved(&in_history, &dest, approvals, |path| {
        git.read(&dir_args(&dest, &["rev-parse", &format!("HEAD:{path}")]))
            .map_or_else(
                |_| super::instructions::DELETED.to_owned(),
                |id| id.trim().to_owned(),
            )
    });
    let unpushed = count(
        git,
        &dir_args(
            &dest,
            &["rev-list", "--count", "HEAD", "--not", "--remotes=origin"],
        ),
    )?;
    if unpushed > 0 {
        git.run(&push_args(&dest, &plan.work_branch))?;
    } else {
        // A fork (M4-013a) starts with its source's pushed commits ahead of the base. Until it has
        // one of its own, its branch is not on GitHub and there is nothing of its own to review.
        let pushed = format!("refs/remotes/origin/{}", plan.work_branch);
        let args = dir_args(&dest, &["rev-parse", "--verify", "--quiet", &pushed]);
        if git.read(&args).is_err() {
            return Ok(PrOutcome::Unchanged);
        }
    }
    let owner = plan.repo.split('/').next().unwrap_or_default();
    let head_ref = format!("{owner}:{}", plan.work_branch);
    if let Some(pull) = api.open_pull(&plan.repo, &head_ref)? {
        return Ok(PrOutcome::Existing {
            pull,
            pushed: unpushed > 0,
        });
    }
    let mut body = body(task, plan, private, &[]);
    if !held.committed.is_empty() {
        let _ = write!(
            body,
            "\nThis branch changes {} with no yes from its owner in Laelaps. Review that change \
             before anything else.\n",
            held.committed.join(", ")
        );
    }
    let pull = api.create_pull(
        &plan.repo,
        &NewPull {
            title: &title,
            head: &plan.work_branch,
            base: &base,
            body: &body,
        },
    )?;
    Ok(PrOutcome::Opened(pull))
}

/// Pushes and opens the pull requests of `plan` (cloned under `root`) for `task`, links them to
/// one another, and writes `prs.json` under `meta`. Never fails: a repo that fails is recorded
/// and the rest go on.
pub fn publish(
    root: &Path,
    meta: &Path,
    plan: &[RepoPlan],
    task: &TaskRef,
    git: &impl Git,
    api: &impl GithubApi,
    approvals: &Path,
) -> Published {
    let mut repos: Vec<PrResult> = plan
        .iter()
        .map(|entry| {
            let mut held = Held::default();
            let outcome = one_repo(root, entry, task, git, api, approvals, &mut held)
                .unwrap_or_else(|reason| PrOutcome::Failed(clip(&reason, 300)));
            PrResult {
                plan: entry.clone(),
                outcome,
                link_error: None,
                held,
            }
        })
        .collect();
    // A yes holds for the task that asked: the next task's writes are asked again.
    super::instructions::clear(approvals);
    let opened_now = repos
        .iter()
        .any(|r| matches!(r.outcome, PrOutcome::Opened(_)));
    let pulls: Vec<(String, PullRequest)> = repos
        .iter()
        .filter_map(|r| r.pull().map(|p| (r.plan.repo.clone(), p.clone())))
        .collect();
    if opened_now && pulls.len() > 1 {
        for result in &mut repos {
            let Some(own) = result.pull().cloned() else {
                continue;
            };
            let others: Vec<(&str, &PullRequest)> = pulls
                .iter()
                .filter(|(repo, _)| *repo != result.plan.repo)
                .map(|(repo, pull)| (repo.as_str(), pull))
                .collect();
            let private = api.private(&result.plan.repo) == Some(true);
            let body = body(task, &result.plan, private, &others);
            if let Err(error) = api.set_body(&result.plan.repo, own.number, &body) {
                result.link_error = Some(clip(&error, 300));
            }
        }
    }
    let published = Published {
        task: task.clone(),
        repos,
    };
    let written = std::fs::create_dir_all(meta).and_then(|()| {
        let report = serde_json::to_vec_pretty(&published.report()).unwrap_or_default();
        std::fs::write(meta.join(PRS_FILE), report)
    });
    if let Err(error) = written {
        tracing::warn!(%error, "could not write the pull request report");
    }
    published
}

fn pull_of(value: &Value) -> Result<PullRequest, String> {
    let number = value["number"]
        .as_u64()
        .ok_or("GitHub's answer has no pull request number")?;
    let url = value["html_url"]
        .as_str()
        .ok_or("GitHub's answer has no pull request link")?;
    Ok(PullRequest {
        number,
        url: url.to_owned(),
        draft: value["draft"].as_bool().unwrap_or(false),
    })
}

impl GithubApi for GithubIssues {
    fn private(&self, repo: &str) -> Option<bool> {
        let value = self.call(reqwest::Method::GET, repo, "", &[], None).ok()?;
        value["private"].as_bool()
    }

    fn default_branch(&self, repo: &str) -> Result<String, String> {
        let value = self.call(reqwest::Method::GET, repo, "", &[], None)?;
        value["default_branch"]
            .as_str()
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "GitHub's answer has no default branch".to_owned())
    }

    fn open_pull(&self, repo: &str, head: &str) -> Result<Option<PullRequest>, String> {
        let value = self.call(
            reqwest::Method::GET,
            repo,
            "/pulls",
            &[("head", head), ("state", "open")],
            None,
        )?;
        value
            .as_array()
            .and_then(|list| list.first())
            .map(pull_of)
            .transpose()
    }

    fn create_pull(&self, repo: &str, pull: &NewPull<'_>) -> Result<PullRequest, String> {
        let body = json!({
            "title": pull.title,
            "head": pull.head,
            "base": pull.base,
            "body": pull.body,
            "draft": true,
        });
        pull_of(&self.call(reqwest::Method::POST, repo, "/pulls", &[], Some(&body))?)
    }

    fn set_body(&self, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.call(
            reqwest::Method::PATCH,
            repo,
            &format!("/pulls/{number}"),
            &[],
            Some(&json!({ "body": body })),
        )
        .map(drop)
    }
}

#[cfg(test)]
mod tests;
