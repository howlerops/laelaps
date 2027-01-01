//! M4-003: a cloud workspace made from one or more GitHub repos.
//!
//! `POST /v1/workspaces` takes `repos`, a list of `{repo: "owner/name", branch?, issue?}` (1 to
//! [`MAX_REPOS`], no repo twice), and optionally `github`, the credential source the outbound
//! handler injects for those repos (`org_credential:<name>` or `secrets_store:<name>`, as
//! M4-004 bindings name it). Each repo gets a directory under `/workspace` (its name, or
//! `owner-name` when two chosen repos share a name) and the work branch `sm/<slug>`, the slug
//! made from the workspace's name. The resolved list ([`RepoPlan`]) is stored with the workspace
//! and handed to the runner as [`REPOS_ENV`] at every start and wake; the runner clones each repo
//! that is not there yet (`sidecar::repo`). No credential is in that list: git and the issue
//! fetch go out bare and the outbound handler adds the token for the chosen repos' paths only
//! ([`bindings`]).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::db::{Db, DbError};
use crate::threads::ApiError;

/// Most repos one workspace is made from.
pub const MAX_REPOS: usize = 10;
/// The env var the runner reads the repo plan from (non-secret JSON, `sidecar::repo`).
pub const REPOS_ENV: &str = "SM_REPOS";
/// The hosts a workspace with repos may reach for them (added to its egress allowlist).
pub const GITHUB_HOSTS: [&str; 2] = ["github.com", "api.github.com"];
const SLUG_MAX: usize = 40;
const BRANCH_MAX: usize = 200;

/// One repo as `POST /v1/workspaces` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoChoice {
    pub owner: String,
    pub name: String,
    pub branch: Option<String>,
    pub issue: Option<u32>,
}

impl RepoChoice {
    /// `owner/name`.
    pub fn repo(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// A chosen repo with where the runner puts it: what is stored and sent as [`REPOS_ENV`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoPlan {
    /// `owner/name`.
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u32>,
    /// The directory under `/workspace`.
    pub dir: String,
    /// The branch the runner checks out after the clone (`sm/<slug>`).
    pub work_branch: String,
    /// The number of the brief this task builds (APP-001): an idea is private to the people who have
    /// it, so nothing in a public repo names it or quotes the answer about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<i64>,
}

/// A GitHub login: 1 to 39 letters, digits and single hyphens, no hyphen at either end.
pub fn valid_owner(owner: &str) -> bool {
    (1..=39).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
}

/// A GitHub repo name: 1 to 100 of `[A-Za-z0-9._-]`, not `.` or `..`.
pub fn valid_repo_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "."
        && name != ".."
}

/// A branch name git accepts and that cannot be read as an option or a path escape.
pub fn valid_branch(branch: &str) -> bool {
    let bad_char = |c: char| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c);
    (1..=BRANCH_MAX).contains(&branch.len())
        && !branch.chars().any(bad_char)
        && !branch.contains("..")
        && !branch.contains("@{")
        && !branch.contains("//")
        && !branch.contains("/.")
        && !branch.starts_with(['-', '/', '.'])
        && !branch.ends_with(['/', '.'])
        && !branch.ends_with(".lock")
        && branch != "@"
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::invalid_request(message)
}

fn parse_one(entry: &Value) -> Result<RepoChoice, ApiError> {
    let object = entry
        .as_object()
        .ok_or_else(|| bad("each repos entry must be an object {repo, branch?, issue?}"))?;
    if let Some(field) = object
        .keys()
        .find(|k| !["repo", "branch", "issue"].contains(&k.as_str()))
    {
        return Err(bad(format!("unknown field {field} in a repos entry")));
    }
    let repo = object
        .get("repo")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("each repos entry needs repo, as owner/name"))?;
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| bad(format!("repo {repo:?} must be owner/name")))?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !valid_owner(owner) || !valid_repo_name(name) {
        return Err(bad(format!(
            "repo {repo:?} must be owner/name with a GitHub owner (letters, digits, single hyphens) and name ([A-Za-z0-9._-])"
        )));
    }
    let branch = match object.get("branch") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|b| valid_branch(b))
                .ok_or_else(|| bad(format!("branch of {repo} is not a valid branch name")))?
                .to_owned(),
        ),
    };
    let issue = match object.get("issue") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .filter(|n| *n > 0)
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| bad(format!("issue of {repo} must be a positive issue number")))?,
        ),
    };
    Ok(RepoChoice {
        owner: owner.to_owned(),
        name: name.to_owned(),
        branch,
        issue,
    })
}

/// Reads `repos`: missing or null is none; otherwise 1 to [`MAX_REPOS`] entries, no repo twice
/// (GitHub names are case-insensitive, so neither are these).
pub fn parse_repos(value: Option<&Value>) -> Result<Vec<RepoChoice>, ApiError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .filter(|l| (1..=MAX_REPOS).contains(&l.len()))
        .ok_or_else(|| {
            bad(format!(
                "repos must be a list of 1 to {MAX_REPOS} {{repo, branch?, issue?}}"
            ))
        })?;
    let mut out: Vec<RepoChoice> = Vec::with_capacity(list.len());
    for entry in list {
        let choice = parse_one(entry)?;
        if out
            .iter()
            .any(|c| c.repo().eq_ignore_ascii_case(&choice.repo()))
        {
            return Err(bad(format!("repo {} is listed twice", choice.repo())));
        }
        out.push(choice);
    }
    Ok(out)
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= SLUG_MAX {
            break;
        }
    }
    slug.truncate(SLUG_MAX);
    slug.trim_end_matches('-').to_owned()
}

/// The work branch of a workspace: `sm/<slug>`, the slug from its name (lowercase `[a-z0-9-]`,
/// runs of anything else one `-`, at most 40), else from its id, never empty.
pub fn work_branch(name: &str, workspace_id: &str) -> String {
    let slug = Some(slugify(name))
        .filter(|s| !s.is_empty())
        .or_else(|| Some(slugify(workspace_id)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "workspace".to_owned());
    format!("sm/{slug}")
}

/// The work branch of a workspace that builds an idea's brief (APP-001): its number and a piece of the
/// workspace's id. A branch can be read by everybody in a public repo, and an idea's title is private.
pub fn build_branch(brief: i64, workspace_id: &str) -> String {
    let id = workspace_id.rsplit('_').next().unwrap_or_default();
    let short: String = slugify(id).chars().take(8).collect();
    format!("sm/build-{brief}-{short}")
}

/// Where each chosen repo goes: its name, or `owner-name` when another chosen repo has the same
/// name. Two repos that would still share a directory are refused.
pub fn plan(
    choices: &[RepoChoice],
    name: &str,
    workspace_id: &str,
    brief: Option<i64>,
) -> Result<Vec<RepoPlan>, ApiError> {
    let branch = brief.map_or_else(
        || work_branch(name, workspace_id),
        |brief| build_branch(brief, workspace_id),
    );
    let mut out: Vec<RepoPlan> = Vec::with_capacity(choices.len());
    for choice in choices {
        let shared = choices
            .iter()
            .filter(|c| c.name.eq_ignore_ascii_case(&choice.name))
            .count()
            > 1;
        let dir = if shared {
            format!("{}-{}", choice.owner, choice.name)
        } else {
            choice.name.clone()
        };
        if let Some(other) = out.iter().find(|p| p.dir.eq_ignore_ascii_case(&dir)) {
            return Err(bad(format!(
                "repos {} and {} would clone into the same directory {dir}",
                other.repo,
                choice.repo()
            )));
        }
        out.push(RepoPlan {
            repo: choice.repo(),
            branch: choice.branch.clone(),
            issue: choice.issue,
            dir,
            work_branch: branch.clone(),
            brief,
        });
    }
    Ok(out)
}

/// The M4-004 bindings that give `source` to exactly the planned repos, as `(id, body)` for
/// `credentials::checked`: per repo, `github-git-<n>` for git's smart HTTP on github.com
/// (`/<owner>/<repo>.git/*` covers `info/refs`, `git-upload-pack` and `git-receive-pack`;
/// `/<owner>/<repo>/*` the same without `.git`) as `Basic x-access-token:<token>`, and
/// `github-api-<n>` for `/repos/<owner>/<repo>/*` on api.github.com as `Bearer <token>`.
pub fn bindings(plan: &[RepoPlan], source: &str) -> Vec<(String, Value)> {
    let mut out = Vec::with_capacity(plan.len() * 2);
    for (index, repo) in plan.iter().enumerate() {
        let n = index + 1;
        let r = &repo.repo;
        out.push((
            format!("github-git-{n}"),
            json!({
                "host": "github.com",
                "paths": [format!("/{r}.git/*"), format!("/{r}/*")],
                "header": "authorization",
                "format": "Basic {basic:x-access-token}",
                "source": source,
            }),
        ));
        out.push((
            format!("github-api-{n}"),
            json!({
                "host": "api.github.com",
                "paths": [format!("/repos/{r}/*")],
                "header": "authorization",
                "format": "Bearer {}",
                "source": source,
            }),
        ));
    }
    out
}

/// The stored plan of a workspace as JSON (an empty list for none).
pub fn stored_json(text: Option<&str>) -> Value {
    text.and_then(|t| serde_json::from_str::<Value>(t).ok())
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]))
}

/// What a start or wake of `workspace_id` gives the runner beside its credential: the
/// [`REPOS_ENV`] value (the stored plan, or `None` for a workspace with no repos, or none in the
/// table: a workspace started by id only) and the thread the workspace was launched with
/// (M4-007b, `SM_LAUNCH_THREAD`: made, or still pending), whose first task gets the issue seed.
pub async fn env_value(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<RunnerPlan, ApiError> {
    let rows = db
        .query(
            "SELECT repos, pending_task, launch_thread_id, test_model, credential_check, early FROM workspaces \
             WHERE id = ? AND org_id = ? AND kind = 'cloud'",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(|e: DbError| ApiError::internal(format!("workspace repos: {e}")))?;
    let Some(row) = rows.first() else {
        return Ok(RunnerPlan::default());
    };
    let text = |column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    // One started ahead of its task (M7-020) gets that task's thread later: its id is known now.
    let launch_thread = text("launch_thread_id").or_else(|| {
        text("pending_task")
            .or_else(|| text("early"))
            .map(|_| super::launch::launch_ids(org_id, workspace_id).thread_id)
    });
    Ok(RunnerPlan {
        repos: text("repos").filter(|text| text != "[]"),
        launch_thread,
        test_model: super::login::flag(row.get("test_model")),
        credential_check_off: row.get("credential_check").and_then(Value::as_i64) == Some(0),
    })
}

/// See [`env_value`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerPlan {
    pub repos: Option<String>,
    pub launch_thread: Option<String>,
    /// M7-017: its Teumi tasks run on Teumi's built-in test model (`SM_TEST_MODEL=1`).
    pub test_model: bool,
    /// M4-014f: its creator turned the credential check off (`SM_CREDENTIAL_CHECK=off` for the
    /// commit check, and no push check in the outbound handler). On by default.
    pub credential_check_off: bool,
}

/// The variable that turns the commit check off ([`RunnerPlan::credential_check_off`]).
pub const CREDENTIAL_CHECK_ENV: &str = "SM_CREDENTIAL_CHECK";

/// The runner's variable for [`RunnerPlan::test_model`].
pub const TEST_MODEL_ENV: &str = "SM_TEST_MODEL";
