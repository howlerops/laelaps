//! Create, start, stop, list and read cloud workspaces (M4-002). `workspace` is the Workspace DO
//! of the workspace, named [`crate::workspace_do::credential::workspace_object`] by the caller.
//!
//! A workspace row (`workspaces`, kind `cloud`) is written first, as `queued`. Admission then
//! either moves it to `running` and starts the sandbox, or leaves it queued and the caller gets
//! `429` with its place; `POST /v1/workspaces/{id}/start` asks again. A start that fails marks
//! the workspace `stopped` and revokes the credential it was given.

use serde_json::{Value, json};

use super::admission::{self, Limits};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role};
use crate::threads::ApiError;
use crate::workspace_do::credential::{
    RunnerOptions, SandboxMachines, start_runner_with, stop_runner,
};
use crate::workspace_do::{InstanceType, WorkspaceControl};

/// Most hostnames in one egress allowlist (the Workspace DO's own limit).
pub const EGRESS_LIMIT: usize = 64;
/// The hosts the outbound handler lets every workspace download from (`READ_ONLY_HOSTS` in
/// workers/workspace/src/outbound.ts, which decides; a test holds the two together).
pub const EGRESS_DOWNLOADS: [&str; 4] = [
    "registry.npmjs.org",
    "index.crates.io",
    "static.crates.io",
    "nsh.dev",
];
const NAME_MAX: usize = 64;
const COLUMNS: &str = "id, org_id, name, status, instance, egress, run_state, queued_at, \
    image_tag, created_at, repos, launch_thread_id, owner_user_id, login_from, borrows_chatgpt, \
    copies_setup, test_model, credential_check, fork_from, EXISTS (SELECT 1 FROM workspace_credentials c WHERE c.org_id = workspaces.org_id \
    AND c.workspace_id = workspaces.id AND c.host = 'api.anthropic.com') AS claude_api_key";

pub(super) fn db_failure(error: DbError) -> ApiError {
    if error.to_string().contains("UNIQUE") {
        return ApiError::new(409, "conflict", "a workspace with this name already exists");
    }
    ApiError::internal(format!("workspaces: {error}"))
}

/// The result of a create or start.
#[derive(Debug, Clone, PartialEq)]
pub enum Created {
    /// The sandbox started: the workspace and the runner start answer.
    Started(Value),
    /// No room under the account limits: the workspace waits at `position` (1 is next).
    Queued { workspace: Value, position: u64 },
}

impl Created {
    /// The API answer (`201` started, `429` queued).
    pub fn to_json(&self) -> Value {
        match self {
            Created::Started(value) => value.clone(),
            Created::Queued {
                workspace,
                position,
            } => json!({
                "error": "queued",
                "message": "the account's container limits are reached; start it again later",
                "position": position,
                "workspace": workspace,
            }),
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Created::Started(_) => 201,
            Created::Queued { .. } => 429,
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= NAME_MAX
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
}

/// A lowercase hostname (RFC 1123 labels), as the Workspace DO checks it.
pub fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The egress preset for Claude Code (M4-008b, docs/ops/harness-login.md): `@claude-code` in a
/// workspace's `egress` stands for [`CLAUDE_CODE_HOSTS`].
pub const CLAUDE_CODE_PRESET: &str = "@claude-code";
/// The hosts Claude Code needs from inside the workspace to sign in with a Claude account and
/// work (code.claude.com/docs/en/network-config, "Network access requirements"): the API, the
/// claude.ai account sign-in, and the OAuth token exchange and refresh. The browser half of the
/// sign-in (claude.com, hCaptcha, Cloudflare's checks) runs on the person's own phone or
/// computer, not in the sandbox. Telemetry and updates are off in the terminal, so their hosts are
/// not needed.
pub const CLAUDE_CODE_HOSTS: [&str; 3] = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
/// Claude's sign-in hosts: no credential binding may name one (`credentials`), so the outbound
/// handler passes Claude Code's own sign-in through as it is.
pub const CLAUDE_SIGN_IN_HOSTS: [&str; 5] = [
    "claude.ai",
    "claude.com",
    "platform.claude.com",
    "console.anthropic.com",
    "sso.claude.com",
];

/// The egress preset for the agents that sign in with a ChatGPT account inside a workspace
/// (M4-009a, docs/ops/agents-in-workspaces.md): Codex, oh-my-pi and Teumi. `@openai` stands for
/// [`OPENAI_HOSTS`]. One preset serves all three: their sign-in and model hosts are the same.
pub const OPENAI_PRESET: &str = "@openai";
/// The hosts Codex (and omp's `openai-codex`, Teumi's `chatgpt`) need from inside the workspace:
/// the device-code sign-in and the token refresh (`auth.openai.com`), the ChatGPT backend that a
/// ChatGPT sign-in works against (`chatgpt.com/backend-api/codex`) and the API that an API-key
/// sign-in works against (`api.openai.com/v1`). Read from codex-rs (rust-v0.179.0:
/// login/src/device_code_auth.rs, login/src/auth/manager.rs, model-provider-info/src/lib.rs),
/// omp's pi-ai 19.6.1 (registry/oauth/openai-codex.ts, pi-catalog wire/codex.ts) and Teumi 0.1.8
/// (teumi-core auth.rs `chatgpt` module, teumi-providers openai_responses.rs). The browser half of
/// the sign-in runs on the person's own phone or computer.
pub const OPENAI_HOSTS: [&str; 3] = ["api.openai.com", "auth.openai.com", "chatgpt.com"];
/// OpenAI's sign-in hosts: like [`CLAUDE_SIGN_IN_HOSTS`], no credential binding may name one, so
/// the agents' own ChatGPT sign-in passes through as it is. `api.openai.com` stays bindable (a
/// model key).
pub const OPENAI_SIGN_IN_HOSTS: [&str; 2] = ["auth.openai.com", "chatgpt.com"];

/// The hosts an egress preset stands for, or `None` for anything else.
fn preset_hosts(entry: &str) -> Option<&'static [&'static str]> {
    match entry {
        CLAUDE_CODE_PRESET => Some(&CLAUDE_CODE_HOSTS),
        OPENAI_PRESET => Some(&OPENAI_HOSTS),
        _ => None,
    }
}

/// Reads `egress`: a list of lowercase hostnames, deduplicated, none added. Missing is empty.
/// The presets [`CLAUDE_CODE_PRESET`] and [`OPENAI_PRESET`] stand for their hosts.
pub fn parse_egress(value: Option<&Value>) -> Result<Vec<String>, ApiError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| ApiError::invalid_request("egress must be an array of hostnames"))?;
    if list.len() > EGRESS_LIMIT {
        return Err(ApiError::invalid_request(format!(
            "egress has more than {EGRESS_LIMIT} hostnames"
        )));
    }
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    for entry in list {
        if let Some(hosts) = entry.as_str().and_then(preset_hosts) {
            for &host in hosts {
                if !out.iter().any(|h| h == host) {
                    out.push(host.to_owned());
                }
            }
            continue;
        }
        let host = entry
            .as_str()
            .filter(|h| valid_hostname(h))
            .ok_or_else(|| {
                ApiError::invalid_request(format!(
                    "egress entry {entry} is not a lowercase hostname"
                ))
            })?;
        if !out.iter().any(|h| h == host) {
            out.push(host.to_owned());
        }
    }
    if out.len() > EGRESS_LIMIT {
        return Err(ApiError::invalid_request(format!(
            "egress has more than {EGRESS_LIMIT} hostnames"
        )));
    }
    Ok(out)
}

/// Reads `instance`: `standard-2` when missing; `lite` to `standard-4` allowed.
pub fn parse_instance(value: Option<&Value>) -> Result<InstanceType, ApiError> {
    match value.filter(|v| !v.is_null()) {
        None => Ok(InstanceType::Standard2),
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
            ApiError::invalid_request(
                "instance must be one of lite, basic, standard-1, standard-2, standard-3, standard-4",
            )
        }),
    }
}

/// The API shape of a workspace row.
pub(super) fn to_json(row: &crate::db::Row) -> Value {
    let egress = row
        .get("egress")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or_else(|| json!([]));
    json!({
        "workspace_id": row.get("id"),
        "name": row.get("name"),
        "status": row.get("status"),
        "instance": row.get("instance"),
        "egress": egress,
        // What every cloud task may download from besides, though its own list doesn't name it.
        "egress_downloads": EGRESS_DOWNLOADS,
        "run_state": row.get("run_state"),
        "image_tag": row.get("image_tag"),
        "created_at": row.get("created_at"),
        "repos": super::repos::stored_json(row.get("repos").and_then(Value::as_str)),
        // The sandbox machine the runner signs in as, and the thread of the task the workspace
        // was launched with (M4-007b), `null` until it is made.
        "machine_id": match (row.get("org_id"), row.get("id")) {
            (Some(Value::String(org)), Some(Value::String(id))) => {
                json!(crate::workspace_do::credential::sandbox_machine_id(org, id))
            }
            _ => Value::Null,
        },
        "launch_thread_id": row.get("launch_thread_id"),
        // Who made it: only they may open its terminal or read its sign-ins (M7-012c).
        "owner_user_id": row.get("owner_user_id"),
        // The workspace whose Claude login this one copies at each start (M4-008c), or null.
        "login_from": row.get("login_from"),
        // Whether it also borrows that workspace's ChatGPT session (M4-009b).
        "borrows_chatgpt": super::login::flag(row.get("borrows_chatgpt")),
        // Whether each start also copies that workspace's settings files (M4-008d).
        "copies_setup": super::login::flag(row.get("copies_setup")),
        // The workspace this one is a fork of (M4-013a): each start copies its project files and
        // kept tools first. Null: not a fork.
        "fork_from": row.get("fork_from"),
        // Whether it runs Claude models on a Claude API key bound on api.anthropic.com, and so
        // never on the Claude plan's sign-in (M4-009d).
        "claude_api_key": super::login::flag(row.get("claude_api_key")),
        // Its Teumi tasks run on Teumi's built-in test model, not a real one (M7-017).
        "test_model": super::login::flag(row.get("test_model")),
        // M4-014f: whether its commits and pushes are checked for credentials (on unless the
        // creator turned it off). The AGENTS.md check is separate and always on.
        "credential_check": row.get("credential_check").and_then(Value::as_i64) != Some(0),
    })
}

pub(super) async fn row(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<crate::db::Row, ApiError> {
    db.query(
        &format!("SELECT {COLUMNS} FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud'"),
        &[workspace_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?
    .into_iter()
    .next()
    .ok_or_else(|| ApiError::new(404, "not_found", "no such workspace"))
}

/// `GET /v1/workspaces`: the org's cloud workspaces, newest first. One started ahead of its task is
/// not among them until the task takes it ([`super::early`]). Viewer.
pub async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM workspaces WHERE org_id = ? AND kind = 'cloud' \
                 AND status != 'archived' AND early IS NULL ORDER BY created_at DESC, id DESC"
            ),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    Ok(json!({ "workspaces": rows.iter().map(to_json).collect::<Vec<_>>() }))
}

/// `GET /v1/workspaces/{id}`. Viewer.
pub async fn get(db: &impl Db, caller: &Principal, workspace_id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    Ok(to_json(&row(db, &caller.org_id, workspace_id).await?))
}

/// `POST /v1/workspaces` `{name, image?, instance?, egress?, sleep_after_ms?, credentials?,
/// repos?, github?, task?}`. `credentials` binds credentials for the outbound handler to inject
/// (M4-004), an object of binding id to `{host, paths, header, format?, source}` as
/// `PUT .../credentials/{binding}` takes. `repos` lists the GitHub repos to clone (M4-003,
/// [`super::repos`]); they add github.com and api.github.com to the egress allowlist, and
/// `github` (a binding source) binds that credential to exactly those repos; for `github_app`
/// each repo must be one the creator's own connected GitHub accounts can push to (M6-001c,
/// `github::accounts`, `403` otherwise, checked before anything is written). `task` (M4-007b,
/// [`super::launch`]) is stored on the row for [`super::launch::launch`] to start once the
/// workspace runs. Admin; audited.
#[allow(clippy::too_many_arguments)]
pub async fn create<'s, M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    body: &Value,
    limits: Limits,
    keys: impl Into<crate::credentials::Sources<'s>>,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
) -> Result<Created, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    create_with(
        db,
        machines,
        workspace,
        caller,
        body,
        limits,
        keys,
        workspace_id,
        now_ms,
        request_id,
        None,
    )
    .await
}

/// [`create`] with what `login_from`'s source holds (M4-009b, `login::require_logins`): with a
/// ChatGPT sign-in there, the new workspace borrows it (`borrows_chatgpt`), its egress gains
/// OpenAI's hosts and a Codex, oh-my-pi or Teumi task needs no model key. `None` is a source with
/// the Claude token alone, as before M4-009b.
#[allow(clippy::too_many_arguments)]
pub async fn create_with<'s, M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    body: &Value,
    limits: Limits,
    keys: impl Into<crate::credentials::Sources<'s>>,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
    logins: Option<crate::workspace_do::LoginKinds>,
) -> Result<Created, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    let sources: crate::credentials::Sources<'s> = keys.into();
    let checked = check(db, caller, body, sources, now_ms, logins).await?;
    create_checked(
        db,
        machines,
        workspace,
        caller,
        &checked,
        limits,
        sources,
        workspace_id,
        now_ms,
        request_id,
        None,
    )
    .await
}

/// A create's body, checked: nothing of it is written yet ([`check`], [`create_checked`]).
#[derive(Debug, Clone)]
pub struct Checked {
    /// What the person called it; empty for one started early, which has no name yet (M7-020).
    pub(super) name: String,
    instance: InstanceType,
    egress: Vec<String>,
    credentials: Vec<(String, crate::credentials::Binding)>,
    repos: Vec<super::repos::RepoChoice>,
    brief: Option<i64>,
    public_repos: bool,
    login_from: Option<String>,
    copies_setup: bool,
    borrows_chatgpt: bool,
    fork_from: Option<String>,
    pub(super) task: Option<super::launch::Task>,
    test_model: bool,
    credential_check: bool,
    image: Option<String>,
    sleep_after_ms: Option<u64>,
}

impl Checked {
    /// The repos as the workspace `workspace_id` called `name` has them: where each goes, and the
    /// branch its work is on.
    pub(super) fn repos_for(
        &self,
        name: &str,
        workspace_id: &str,
    ) -> Result<Vec<super::repos::RepoPlan>, ApiError> {
        super::repos::plan(&self.repos, name, workspace_id, self.brief)
    }

    /// Everything that decides how the workspace is made, and nothing of the task or the name: a
    /// workspace started early fits a create with the same one (M7-020, [`super::early`]).
    pub(super) fn shape(&self) -> String {
        let repos: Vec<Value> = self
            .repos
            .iter()
            .map(|r| json!([r.repo().to_ascii_lowercase(), r.branch, r.issue]))
            .collect();
        let credentials: Vec<Value> = self
            .credentials
            .iter()
            .map(|(id, binding)| json!([id, binding.shape()]))
            .collect();
        json!([
            self.instance,
            self.egress,
            credentials,
            repos,
            self.public_repos,
            self.login_from,
            self.copies_setup,
            self.borrows_chatgpt,
            self.test_model,
            self.credential_check,
            self.image,
            self.sleep_after_ms,
        ])
        .to_string()
    }

    /// Whether the workspace is made ahead of its task at all: a full copy takes its source's files
    /// as they are when it starts, and a build is its brief's.
    pub(super) fn can_start_early(&self) -> bool {
        self.fork_from.is_none() && self.brief.is_none()
    }
}

/// Checks everything a create's body asks for, and writes nothing. `logins` as for [`create_with`].
pub async fn check(
    db: &impl Db,
    caller: &Principal,
    body: &Value,
    sources: crate::credentials::Sources<'_>,
    now_ms: u64,
    logins: Option<crate::workspace_do::LoginKinds>,
) -> Result<Checked, ApiError> {
    caller.require(Role::Admin)?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| valid_name(name))
        .ok_or_else(|| {
            ApiError::invalid_request("name must be 1 to 64 letters, digits, spaces, _ . or -")
        })?;
    let instance = parse_instance(body.get("instance"))?;
    let mut egress = parse_egress(body.get("egress"))?;
    // Credentials to inject (M4-004), checked before anything is written.
    let mut credentials =
        crate::credentials::checked_many(db, caller, body.get("credentials")).await?;
    // The repos to clone (M4-003) and the GitHub credential for exactly those.
    let choices = super::repos::parse_repos(body.get("repos"))?;
    let brief = crate::ideas::builds::named(body.get("build"))?.map(|(_, number)| number);
    let repos = super::repos::plan(&choices, name, "", brief)?;
    if !repos.is_empty() {
        for host in super::repos::GITHUB_HOSTS {
            if !egress.iter().any(|h| h == host) {
                egress.push(host.to_owned());
            }
        }
        if egress.len() > EGRESS_LIMIT {
            return Err(ApiError::invalid_request(format!(
                "egress has more than {EGRESS_LIMIT} hostnames with github.com and api.github.com added for the repos"
            )));
        }
    }
    // M4-014a: whether a task here could push to a repo that is not known to be private. Only a
    // GitHub credential lets the workspace push; with the GitHub App each repo is asked about.
    let mut public_repos = false;
    match body.get("github").filter(|v| !v.is_null()) {
        None => {}
        Some(_) if repos.is_empty() => {
            return Err(ApiError::invalid_request(
                "github names the credential for repos; give repos too",
            ));
        }
        Some(source) => {
            let source = source.as_str().ok_or_else(|| {
                ApiError::invalid_request(
                    "github must be org_credential:<name>, secrets_store:<name> or github_app",
                )
            })?;
            let bindings = super::repos::bindings(&repos, source);
            if credentials.len() + bindings.len() > crate::credentials::MAX_BINDINGS {
                return Err(ApiError::invalid_request(format!(
                    "credentials and the repos' GitHub bindings come to more than {}",
                    crate::credentials::MAX_BINDINGS
                )));
            }
            for (id, binding) in &bindings {
                if credentials.iter().any(|(taken, _)| taken == id) {
                    return Err(ApiError::invalid_request(format!(
                        "credential binding {id} is the repos' GitHub binding; name yours otherwise"
                    )));
                }
                credentials.push((
                    id.clone(),
                    crate::credentials::checked(db, caller, id, binding).await?,
                ));
            }
            // M6-001c: the GitHub App reaches whatever its installations cover, so a workspace
            // gets it only for repos the creator's own connected GitHub accounts can push to.
            if source == crate::credentials::GITHUB_APP {
                let access = sources.access.ok_or_else(|| {
                    ApiError::new(
                        503,
                        "not_configured",
                        "this hub cannot check your GitHub access to the repos (github_app)",
                    )
                })?;
                let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
                for repo in &repos {
                    match access.push_check(&caller.user_id, &repo.repo, now).await? {
                        None => return Err(crate::github::accounts::refused(&repo.repo)),
                        Some(Some(true)) => {}
                        Some(_) => public_repos = true,
                    }
                }
            } else {
                public_repos = true;
            }
        }
    }
    // A copy of the caller's Claude login from another of their workspaces (M4-008c): theirs to
    // ask for only. The route checked that the source holds one.
    let login_from = super::login::parse(body.get("login_from"))?;
    // M4-008d: with it, the source's settings files too, unless the body says no.
    let copies_setup =
        super::login::parse_copy_setup(body.get("copy_setup"), login_from.is_some())?;
    // M4-009d: the Claude plan's sign-in or a Claude API key, never both. Checked before the
    // source is: a task with no agent here runs Teumi (M4-009f), which may use either.
    super::claude_key::plan_or_key(
        login_from.is_some(),
        body.get("task")
            .and_then(|task| task.get("agent"))
            .and_then(Value::as_str),
        credentials
            .iter()
            .any(|(_, binding)| binding.host() == super::claude_key::ANTHROPIC_HOST),
    )?;
    // M4-013a: a fork of another of the caller's workspaces starts with its files.
    let fork_from = super::login::parse_fork(body.get("fork_from"))?;
    if let Some(source) = &fork_from {
        super::login::owned_fork_source(db, caller, source).await?;
    }
    // M4-009b: a source with a ChatGPT sign-in lends it too.
    let borrows_chatgpt = login_from.is_some() && logins.is_some_and(|k| k.chatgpt);
    let copies_claude = login_from.is_some() && logins.is_none_or(|k| k.claude);
    if let Some(source) = &login_from {
        super::login::owned_source(db, caller, source).await?;
        // Claude Code needs its hosts to work on the copied login, and the other agents OpenAI's
        // on the borrowed one.
        let openai: &[&str] = if borrows_chatgpt { &OPENAI_HOSTS } else { &[] };
        for host in CLAUDE_CODE_HOSTS.iter().chain(openai) {
            if !egress.iter().any(|h| h == host) {
                egress.push((*host).to_owned());
            }
        }
        if egress.len() > EGRESS_LIMIT {
            return Err(ApiError::invalid_request(format!(
                "egress has more than {EGRESS_LIMIT} hostnames with the sign-ins' hosts added for login_from"
            )));
        }
    }
    // The task to launch with (M4-007b), checked before anything is written. With no agent named
    // it runs Teumi (M4-009f), which needs the copied Claude token, a borrowed ChatGPT sign-in or
    // a Claude API key; the other harnesses need theirs (M4-008b).
    let task = super::launch::parse_task_for(body.get("task"), super::launch::DEFAULT_AGENT)?;
    // M7-017: Teumi's built-in test model, for checking the whole path with no model use. Only
    // when asked for (off otherwise), and only for Teumi.
    let test_model = match body.get("test_model") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => {
            let agent = body
                .get("task")
                .and_then(|task| task.get("agent"))
                .and_then(Value::as_str)
                .unwrap_or(super::launch::DEFAULT_AGENT);
            if agent != "teumi" {
                return Err(ApiError::invalid_request(
                    "test_model runs Teumi's test model: the task's agent must be teumi",
                ));
            }
            true
        }
        Some(_) => {
            return Err(ApiError::invalid_request(
                "test_model must be true or false",
            ));
        }
    };
    // M4-014f: the credential check's off switch, on unless the creator says `false`.
    let credential_check = match body.get("credential_check") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => true,
        Some(Value::Bool(false)) => false,
        Some(_) => {
            return Err(ApiError::invalid_request(
                "credential_check must be true or false",
            ));
        }
    };
    // A test-model task needs no sign-in or key: it uses no model (M7-017).
    if !test_model {
        super::launch::require_model_key(
            task.as_ref(),
            credentials.iter().map(|(_, binding)| binding.host()),
            copies_claude,
            borrows_chatgpt,
        )?;
    }
    let image = body
        .get("image")
        .and_then(Value::as_str)
        .filter(|i| !i.is_empty());
    let sleep_after_ms = match body.get("sleep_after_ms") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            ApiError::invalid_request("sleep_after_ms must be a whole number of milliseconds")
        })?),
    };
    Ok(Checked {
        name: name.to_owned(),
        instance,
        egress,
        credentials,
        repos: choices,
        brief,
        public_repos,
        login_from,
        copies_setup,
        borrows_chatgpt,
        fork_from,
        task,
        test_model,
        credential_check,
        image: image.map(str::to_owned),
        sleep_after_ms,
    })
}

/// Makes the workspace [`check`] found in order: writes it, then admits and starts it. `early` is
/// [`super::early`]'s: the workspace is started ahead of its task, hidden until it gets one.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_checked<M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    checked: &Checked,
    limits: Limits,
    sources: crate::credentials::Sources<'_>,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
    early: Option<&super::early::Early>,
) -> Result<Created, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    let Checked {
        name,
        instance,
        egress,
        credentials,
        public_repos,
        login_from,
        copies_setup,
        borrows_chatgpt,
        fork_from,
        task,
        test_model,
        credential_check,
        image,
        sleep_after_ms,
        ..
    } = checked.clone();
    let image = image.as_deref();
    let repos = checked.repos_for(&name, workspace_id)?;
    let task_text = task
        .as_ref()
        .and_then(|task| serde_json::to_string(task).ok());
    let repos_text = (!repos.is_empty())
        .then(|| serde_json::to_string(&repos).unwrap_or_else(|_| "[]".to_owned()));
    let instance_name = serde_json::to_value(instance)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let egress_text = serde_json::to_string(&egress).unwrap_or_else(|_| "[]".to_owned());
    db.execute(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, instance, egress, \
         run_state, queued_at, repos, pending_task, login_from, borrows_chatgpt, copies_setup, \
         public_repos, test_model, credential_check, fork_from, early, early_at, early_key) \
         VALUES (?, ?, ?, 'cloud', ?, ?, ?, 'queued', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?, ?, \
         ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            workspace_id.into(),
            caller.org_id.as_str().into(),
            name.as_str().into(),
            caller.user_id.as_str().into(),
            instance_name.as_str().into(),
            egress_text.as_str().into(),
            repos_text.map_or(Param::Null, Param::Text),
            task_text.map_or(Param::Null, Param::Text),
            login_from.clone().map_or(Param::Null, Param::Text),
            Param::Int(i64::from(borrows_chatgpt)),
            Param::Int(i64::from(copies_setup)),
            Param::Int(i64::from(public_repos)),
            Param::Int(i64::from(test_model)),
            Param::Int(i64::from(credential_check)),
            fork_from.clone().map_or(Param::Null, Param::Text),
            early.map_or(Param::Null, |_| super::early::WANTED.into()),
            early.map_or(Param::Null, |e| Param::Int(e.at_ms)),
            early.map_or(Param::Null, |e| Param::Text(e.key.clone())),
        ],
    )
    .await
    .map_err(db_failure)?;
    // The image version it runs (M4-001): the one asked for if registered, else the default.
    match image {
        Some(tag)
            if crate::images::find(db, &caller.org_id, tag)
                .await?
                .is_some() =>
        {
            db.execute(
                "UPDATE workspaces SET image_tag = ? WHERE id = ?",
                &[tag.into(), workspace_id.into()],
            )
            .await
            .map_err(db_failure)?;
        }
        Some(_) => {}
        None => {
            crate::images::assign_default(db, &caller.org_id, workspace_id).await?;
        }
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.create",
            "workspace",
            workspace_id,
            request_id,
            json!({
                "name": name,
                "instance": instance_name,
                "egress": egress,
                "repos": repos.iter().map(|r| r.repo.as_str()).collect::<Vec<_>>(),
                "task": task.is_some(),
                "login_from": login_from,
                "borrows_chatgpt": borrows_chatgpt,
                "copies_setup": copies_setup,
                "fork_from": fork_from,
                "early": early.is_some(),
            }),
        ),
    )
    .await?;
    for (binding_id, binding) in &credentials {
        crate::credentials::store(
            db,
            caller,
            workspace_id,
            binding_id,
            binding,
            i64::try_from(now_ms).unwrap_or(i64::MAX),
            request_id,
        )
        .await?;
    }
    let run = Run {
        workspace_id,
        instance,
        egress,
        image: image.map(str::to_owned),
        sleep_after_ms,
        login_from,
        borrow_chatgpt: borrows_chatgpt,
        copy_setup: copies_setup,
        moved_to: None,
        fork_from,
    };
    admit_and_start(
        db, machines, workspace, caller, run, limits, sources, now_ms, request_id,
    )
    .await
}

/// `POST /v1/workspaces/{id}/start`: starts a queued or stopped workspace again (admission
/// first). Admin.
#[allow(clippy::too_many_arguments)]
pub async fn start<'s, M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    workspace_id: &str,
    limits: Limits,
    keys: impl Into<crate::credentials::Sources<'s>>,
    now_ms: u64,
    request_id: &str,
) -> Result<Created, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    caller.require(Role::Admin)?;
    let row = row(db, &caller.org_id, workspace_id).await?;
    let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    if text("status").as_deref() == Some("archived") {
        return Err(ApiError::new(404, "not_found", "no such workspace"));
    }
    // Its tasks work with its owner's sign-ins, keys and GitHub access, so its owner starts it.
    if text("owner_user_id").is_some_and(|owner| owner != caller.user_id) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner may start it: it works with that person's own sign-ins and access",
        ));
    }
    match text("run_state").as_deref() {
        Some("running") => {
            return Err(ApiError::new(
                409,
                "invalid_state",
                "workspace is already running",
            ));
        }
        Some("queued") => {}
        _ => {
            db.execute(
                "UPDATE workspaces SET run_state = 'queued', \
                 queued_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
                &[workspace_id.into()],
            )
            .await
            .map_err(db_failure)?;
        }
    }
    let egress = text("egress")
        .and_then(|e| serde_json::from_str::<Vec<String>>(&e).ok())
        .unwrap_or_default();
    // A workspace with a copied login copies it again at each start (M4-008c): its owner's to
    // start, from a source they still own.
    let login_from = text("login_from");
    if let Some(source) = &login_from {
        super::login::owned_source(db, caller, source)
            .await
            .map_err(|error| ApiError::new(409, "invalid_state", error.message))?;
    }
    // M4-001h: a workspace on an older image starts on the org's default.
    let moved_to = crate::images::newer_default(db, &caller.org_id, workspace_id)
        .await?
        .map(|(tag, _)| tag);
    // A fork copies its source's files again at each start (M4-013a): the owner's to start too.
    let fork_from = text("fork_from");
    if let Some(source) = &fork_from {
        super::login::owned_fork_source(db, caller, source)
            .await
            .map_err(|error| ApiError::new(409, "invalid_state", error.message))?;
    }
    let run = Run {
        workspace_id,
        instance: admission::parse_instance(&text("instance").unwrap_or_default()),
        egress,
        image: moved_to.clone().or_else(|| text("image_tag")),
        moved_to,
        sleep_after_ms: None,
        borrow_chatgpt: login_from.is_some() && super::login::flag(row.get("borrows_chatgpt")),
        copy_setup: login_from.is_some() && super::login::flag(row.get("copies_setup")),
        login_from,
        fork_from,
    };
    admit_and_start(
        db,
        machines,
        workspace,
        caller,
        run,
        limits,
        keys.into(),
        now_ms,
        request_id,
    )
    .await
}

struct Run<'a> {
    workspace_id: &'a str,
    instance: InstanceType,
    egress: Vec<String>,
    image: Option<String>,
    sleep_after_ms: Option<u64>,
    /// The workspace whose Claude login the start copies (M4-008c), checked by the caller.
    login_from: Option<String>,
    /// Whether the start also borrows its ChatGPT session (M4-009b).
    borrow_chatgpt: bool,
    /// M4-001h: the default image's tag this start moves the workspace to, recorded once it runs.
    moved_to: Option<String>,
    /// Whether the start also copies its settings files (M4-008d).
    copy_setup: bool,
    /// The workspace whose files the start copies first (M4-013a), checked by the caller.
    fork_from: Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn admit_and_start<M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    run: Run<'_>,
    limits: Limits,
    sources: crate::credentials::Sources<'_>,
    now_ms: u64,
    request_id: &str,
) -> Result<Created, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    let id = run.workspace_id;
    if let Some(position) = admission::admit(db, id, run.instance, limits).await? {
        let workspace = to_json(&row(db, &caller.org_id, id).await?);
        return Ok(Created::Queued {
            workspace,
            position,
        });
    }
    let options = RunnerOptions {
        image: run.image.as_deref(),
        instance: Some(run.instance),
        sleep_after_ms: run.sleep_after_ms,
        egress: Some(run.egress),
        keys: sources.keys,
        github: sources.github,
        login_from: run.login_from.as_deref().map(|source| {
            crate::workspace_do::credential::workspace_object(&caller.org_id, source)
        }),
        borrow_chatgpt: run.borrow_chatgpt,
        copy_setup: run.copy_setup,
        fork_from: run.fork_from.as_deref().map(|source| {
            crate::workspace_do::credential::workspace_object(&caller.org_id, source)
        }),
    };
    let started = start_runner_with(
        db, machines, workspace, caller, id, options, now_ms, request_id,
    )
    .await;
    match started {
        Ok(started) => {
            if let Some(source) = &run.login_from {
                // Ids only: never anything of the login.
                audit::record(
                    db,
                    &Event::by(
                        caller,
                        "workspace.login_copied",
                        "workspace",
                        id,
                        request_id,
                        if run.borrow_chatgpt {
                            json!({ "from": source, "chatgpt": true })
                        } else {
                            json!({ "from": source })
                        },
                    ),
                )
                .await?;
                // M4-008d: the settings files, when they came. Ids and counts only.
                if let Some(setup) = started.start.setup.filter(|s| s.copied) {
                    audit::record(
                        db,
                        &Event::by(
                            caller,
                            "workspace.setup_copied",
                            "workspace",
                            id,
                            request_id,
                            json!({ "from": source, "files": setup.files, "skipped": setup.skipped }),
                        ),
                    )
                    .await?;
                }
            }
            if let Some(tag) = &run.moved_to {
                crate::workspace_do::credential::moved_image(db, caller, id, tag).await;
            }
            if let (Some(source), Some(forked)) = (&run.fork_from, started.start.forked) {
                // M4-013a: the fork's files came. Ids and a count only.
                audit::record(
                    db,
                    &Event::by(
                        caller,
                        "workspace.forked",
                        "workspace",
                        id,
                        request_id,
                        json!({ "from": source, "dirs": forked.dirs }),
                    ),
                )
                .await?;
            }
            let row = row(db, &caller.org_id, id).await?;
            let mut out = json!({ "workspace": to_json(&row) });
            out["runner"] = started.to_json();
            Ok(Created::Started(out))
        }
        Err(error) => {
            set_run_state(db, id, "stopped").await?;
            Err(error)
        }
    }
}

/// Marks a cloud workspace of `org_id` stopped after its runner was stopped by the runner route
/// (no row: a workspace started there by id only, which admission does not count).
pub async fn mark_stopped(db: &impl Db, org_id: &str, workspace_id: &str) -> Result<(), ApiError> {
    db.execute(
        "UPDATE workspaces SET run_state = 'stopped', queued_at = NULL WHERE id = ? AND org_id = ? \
         AND kind = 'cloud' AND run_state IS NOT NULL",
        &[workspace_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}

async fn set_run_state(db: &impl Db, workspace_id: &str, state: &str) -> Result<(), ApiError> {
    db.execute(
        "UPDATE workspaces SET run_state = ?, queued_at = NULL, \
         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ? AND kind = 'cloud'",
        &[Param::Text(state.to_owned()), workspace_id.into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}

/// `DELETE /v1/workspaces/{id}`: stops the sandbox, revokes its credential and archives the
/// workspace. Admin. With `archive` false (the runner route's stop) it only marks it stopped.
#[allow(clippy::too_many_arguments)]
pub async fn stop<M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    workspace_id: &str,
    archive: bool,
    request_id: &str,
) -> Result<Value, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    caller.require(Role::Admin)?;
    let found = row(db, &caller.org_id, workspace_id).await?;
    let already = found.get("status").and_then(Value::as_str) == Some("archived");
    if archive && !already {
        // Deleting it deletes its files and the sign-ins saved in it for good, so only the person
        // whose workspace it is may do that (as only they may start it, #222), and the org owner:
        // every workspace runs on the org owner's account, so they can remove one that costs them.
        // One with nobody on record is the org owner's. Other admins get 403.
        let owner = found.get("owner_user_id").and_then(Value::as_str);
        if !crate::machines::owner::is_theirs(caller, owner) && caller.role != Role::Owner {
            return Err(ApiError::new(
                403,
                "forbidden",
                "only the workspace's owner may delete it: its files and saved sign-ins go for good",
            ));
        }
    }
    let stopped = stop_runner(db, machines, workspace, caller, workspace_id, request_id).await?;
    set_run_state(db, workspace_id, "stopped").await?;
    // Dec 30 (Jacob: "Delete backups too"): deleting it deletes its sleep backups and its
    // checkpoints first; if that fails it is not archived, so a second try finishes it. One
    // archived before this keeps what it has.
    if archive && !already {
        let gone =
            crate::checkpoints::backup::forget_all(db, workspace, &caller.org_id, workspace_id)
                .await?;
        audit::record(
            db,
            &Event::by(
                caller,
                "workspace.archive",
                "workspace",
                workspace_id,
                request_id,
                json!({
                    "owner_user_id": found.get("owner_user_id").cloned().unwrap_or(Value::Null),
                    "backups_deleted": gone.deleted,
                    "backups_waiting": gone.waiting,
                }),
            ),
        )
        .await?;
        db.execute(
            "UPDATE workspaces SET status = 'archived', \
             archived_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
            &[workspace_id.into()],
        )
        .await
        .map_err(db_failure)?;
    }
    Ok(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_claude_code_preset_stands_for_its_hosts_once() {
        let egress = parse_egress(Some(&json!([
            "registry.npmjs.org",
            "@claude-code",
            "claude.ai",
            "@claude-code"
        ])))
        .expect("egress");
        assert_eq!(
            egress,
            [
                "registry.npmjs.org",
                "api.anthropic.com",
                "claude.ai",
                "platform.claude.com"
            ]
        );
        // Only the exact preset: anything else with an @ is not a hostname.
        for bad in ["@claude", "@Claude-Code", "claude-code@"] {
            assert_eq!(parse_egress(Some(&json!([bad]))).unwrap_err().status, 400);
        }
        // The preset counts toward the limit.
        let mut many: Vec<Value> = (0..EGRESS_LIMIT - 1)
            .map(|i| json!(format!("h{i}.example")))
            .collect();
        many.push(json!(CLAUDE_CODE_PRESET));
        assert_eq!(
            parse_egress(Some(&Value::Array(many))).unwrap_err().status,
            400
        );
    }

    /// What the page shows as allowed is what the outbound handler lets through.
    #[test]
    fn the_default_downloads_are_the_outbound_handlers() {
        let handler = include_str!("../../../../workers/workspace/src/outbound.ts");
        let (_, rest) = handler
            .split_once("export const READ_ONLY_HOSTS: readonly string[] = ")
            .expect("READ_ONLY_HOSTS in outbound.ts");
        let (list, _) = rest.split_once(';').expect("its end");
        let hosts: Vec<String> = serde_json::from_str(list).expect("a list of hosts");
        assert_eq!(hosts, EGRESS_DOWNLOADS);
    }

    #[test]
    fn the_openai_preset_stands_for_its_hosts_and_counts_toward_the_limit() {
        let egress = parse_egress(Some(&json!([
            "@openai",
            "chatgpt.com",
            "@claude-code",
            "@openai"
        ])))
        .expect("egress");
        assert_eq!(
            egress,
            [
                "api.openai.com",
                "auth.openai.com",
                "chatgpt.com",
                "api.anthropic.com",
                "claude.ai",
                "platform.claude.com"
            ]
        );
        for bad in ["@OpenAI", "@codex", "@omp", "@teumi", "openai@"] {
            assert_eq!(parse_egress(Some(&json!([bad]))).unwrap_err().status, 400);
        }
        let mut many: Vec<Value> = (0..EGRESS_LIMIT - 2)
            .map(|i| json!(format!("h{i}.example")))
            .collect();
        many.push(json!(OPENAI_PRESET));
        assert_eq!(
            parse_egress(Some(&Value::Array(many))).unwrap_err().status,
            400
        );
        // The API host stays bindable (a model key); the sign-in hosts do not.
        assert!(!OPENAI_SIGN_IN_HOSTS.contains(&"api.openai.com"));
        for host in OPENAI_HOSTS {
            assert!(valid_hostname(host));
        }
    }

    #[test]
    fn claude_code_needs_no_sign_in_host_bound() {
        for host in CLAUDE_CODE_HOSTS {
            assert!(valid_hostname(host));
        }
        // The API host stays bindable (an optional model key); the sign-in hosts do not.
        assert!(!CLAUDE_SIGN_IN_HOSTS.contains(&"api.anthropic.com"));
        for host in ["claude.ai", "platform.claude.com"] {
            assert!(CLAUDE_SIGN_IN_HOSTS.contains(&host));
        }
    }
}
