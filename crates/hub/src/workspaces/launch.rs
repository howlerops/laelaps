//! Launch a task with a cloud workspace (M4-007b): `POST /v1/workspaces` with a `task` starts it
//! as the first task of a thread on the workspace's sandbox machine, so one call from the phone
//! takes a prompt and repos to a running agent.
//!
//! The task is checked before anything is written ([`parse_task`]) and stored on the workspace
//! row (`pending_task`). Once the workspace is admitted and its sandbox started, [`launch`] makes
//! the thread exactly as `POST /v1/threads` does: the same checks, host mapping and audit
//! (`dispatch::claim_thread`), then the Thread DO's create with the prompt, which queues the
//! `dispatch` command on the sandbox machine. The runner gets it after its `hello`, whether it is
//! up yet or not. A queued workspace (`429`) keeps its task until `POST .../start` admits it.
//!
//! The thread, task and idempotency key are derived from the org and the workspace, so a start
//! that is retried after a failure reaches the same thread and never makes a second one; the
//! task is cleared from the row once its thread exists.

use protocol::turn_event::is_valid_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::a2a::Threads;
use crate::auth::Principal;
use crate::db::{Db, Param};
use crate::threads::{ApiError, MAX_TITLE_CHARS};
use crate::workspace_do::credential::sandbox_machine_id;

/// Most bytes in a task's prompt.
pub const PROMPT_MAX_BYTES: usize = 32 * 1024;
/// Most files a task starts with.
pub const FILES_MAX: usize = 10;
/// The agent a task runs with when it names none (M4-009f): Teumi, Laelaps's own agent
/// (howlerops/teumi), in the image since M4-009a. It runs on the owner's copied Claude plan token
/// (`sm claude-plan`, M4-009e), a borrowed ChatGPT sign-in (M4-009b) or a Claude API key bound on
/// `api.anthropic.com` (M4-009d); a task with none of them is refused ([`require_model_key`]).
/// Claude Code, oh-my-pi and Codex stay choices (`task.agent`).
pub const DEFAULT_AGENT: &str = "teumi";
/// Where the workspace's repos are, and where the task's agent runs.
pub const WORKSPACE_PATH: &str = "/workspace";
/// The variable a start or wake names the launch thread in for the runner, whose first task gets
/// the repos' issue seed (`sidecar::repo::LAUNCH_THREAD_ENV`).
pub const LAUNCH_THREAD_ENV: &str = "SM_LAUNCH_THREAD";
/// The permission modes a thread may ask for (client-api.md §5.2), strictest first.
pub const PERMISSION_MODES: [&str; 4] = ["plan", "default", "acceptEdits", "bypassPermissions"];

/// The agent that runs only on its owner's copied Claude login (`login_from`, M4-008c): the
/// unmodified Claude Code. It was the default with `login_from` until M4-009f made Teumi the
/// default everywhere ([`DEFAULT_AGENT`]).
pub const LOGIN_AGENT: &str = super::login::CLAUDE_CODE_AGENT;

/// The agent that is Teumi.
pub const TEUMI_AGENT: &str = "teumi";

/// Why a Teumi task is refused when it has nothing to run on (M4-009f): what to sign in to.
pub const TEUMI_NEEDS_SIGN_IN: &str = "Teumi needs a sign-in to run on, and this workspace would \
    have none: sign in to Claude (Sign in to Claude on New workspace, or program=setup-token in \
    your sign-in workspace's terminal) or to ChatGPT (Sign in with ChatGPT, or program=codex-login \
    there) and give login_from, or bind a Claude API key on api.anthropic.com in credentials, or \
    pick another agent (task.agent) (docs/ops/agents-in-workspaces.md)";

/// The model APIs a task's harness can work with (M4-008b): a workspace launched with a task must
/// bind a model key to one of them (M4-004), unless its task runs Claude Code on the owner's
/// copied login (M4-008c).
pub const MODEL_HOSTS: [&str; 4] = [
    "api.anthropic.com",
    "api.openai.com",
    "openrouter.ai",
    "generativelanguage.googleapis.com",
];

/// Checks that a workspace with a task can run it: a `claude-code` task on a workspace that starts
/// with its owner's Claude login (`login`, M4-008c) needs nothing more, nor does a Codex, oh-my-pi
/// or Teumi task on one that borrows its owner's ChatGPT session (`chatgpt`, M4-009b); any other
/// task needs a model key, a credential binding on one of [`MODEL_HOSTS`] among `hosts`. `400`
/// with what to do otherwise (docs/ops/harness-login.md, which quotes the terms).
pub fn require_model_key<'h>(
    task: Option<&Task>,
    hosts: impl IntoIterator<Item = &'h str>,
    login: bool,
    chatgpt: bool,
) -> Result<(), ApiError> {
    let Some(task) = task else {
        return Ok(());
    };
    let hosts: Vec<&str> = hosts.into_iter().collect();
    // M4-009f: Teumi, the default, runs on the copied Claude token, a borrowed ChatGPT sign-in or
    // a Claude API key, and on nothing else: refused here rather than started to fail.
    if task.agent == TEUMI_AGENT {
        if login || chatgpt || hosts.contains(&super::claude_key::ANTHROPIC_HOST) {
            return Ok(());
        }
        return Err(ApiError::invalid_request(TEUMI_NEEDS_SIGN_IN));
    }
    if login && task.agent == LOGIN_AGENT {
        return Ok(());
    }
    // omp and Teumi run Claude models on the copied setup token (M4-009e).
    if login && matches!(task.agent.as_str(), "omp" | "teumi") {
        return Ok(());
    }
    if chatgpt && super::login::CHATGPT_AGENTS.contains(&task.agent.as_str()) {
        return Ok(());
    }
    if hosts.iter().any(|host| MODEL_HOSTS.contains(host)) {
        return Ok(());
    }
    Err(ApiError::invalid_request(format!(
        "task needs a Claude login or a model key: give login_from (one of your workspaces with \
         egress \"@claude-code\" where you ran setup-token in the terminal) to run Claude Code, \
         oh-my-pi or Teumi on your own sign-in, or bind a model key in credentials (a host among {}) for {} \
         (docs/ops/harness-login.md)",
        MODEL_HOSTS.join(", "),
        task.agent
    )))
}

/// The task a workspace is launched with, as stored on its row until its thread is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub prompt: String,
    /// The files sent with the prompt (M7-019): the parts `POST /v1/attachments` answered, checked
    /// by [`is_file_part`] and otherwise as they came.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The model it starts with, by the agent's own name for it (APP-007).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Whether `part` is a file part (`ContentPart::File`) as the Thread DO reads it, so that a bad one
/// is refused here, before a workspace is made for it. By hand, to keep the Worker small.
fn is_file_part(part: &Value) -> bool {
    let text = |name: &str| part.get(name).is_some_and(Value::is_string);
    part.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            ["type", "name", "mime_type", "url", "size", "sha256"].contains(&key.as_str())
        })
    }) && part.get("type").and_then(Value::as_str) == Some("file")
        && text("name")
        && text("mime_type")
        && text("url")
        && part
            .get("size")
            .is_none_or(|size| size.is_u64() || size.is_null())
        && part
            .get("sha256")
            .is_none_or(|hash| hash.is_string() || hash.is_null())
}

/// Reads `task`: `{prompt, files?, title?, agent?, permission_mode?, model?}`; missing or `null` is none.
/// The prompt is 1 to [`PROMPT_MAX_BYTES`] bytes and not blank, the files at most [`FILES_MAX`]
/// file parts, the title 1 to `MAX_TITLE_CHARS` characters as a thread's, the agent a harness id
/// (default [`DEFAULT_AGENT`]) and the mode one of [`PERMISSION_MODES`]. `400` otherwise.
pub fn parse_task(value: Option<&Value>) -> Result<Option<Task>, ApiError> {
    parse_task_for(value, DEFAULT_AGENT)
}

/// [`parse_task`] with `default_agent` for a task that names none.
pub fn parse_task_for(
    value: Option<&Value>,
    default_agent: &str,
) -> Result<Option<Task>, ApiError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let task = value
        .as_object()
        .ok_or_else(|| ApiError::invalid_request("task must be an object with a prompt"))?;
    let field = |name: &str| -> Result<Option<&str>, ApiError> {
        match task.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.as_str())),
            Some(_) => Err(ApiError::invalid_request(format!(
                "task.{name} must be a string"
            ))),
        }
    };
    let prompt = field("prompt")?
        .filter(|p| !p.trim().is_empty() && p.len() <= PROMPT_MAX_BYTES)
        .ok_or_else(|| {
            ApiError::invalid_request(format!(
                "task.prompt must be 1 to {PROMPT_MAX_BYTES} bytes of text"
            ))
        })?;
    let files = match task.get("files") {
        None | Some(Value::Null) => Vec::new(),
        Some(files) => files
            .as_array()
            .filter(|files| files.len() <= FILES_MAX && files.iter().all(is_file_part))
            .cloned()
            .ok_or_else(|| {
                ApiError::invalid_request(format!(
                    "task.files must be at most {FILES_MAX} file parts from POST /v1/attachments"
                ))
            })?,
    };
    let title = match field("title")?.map(str::trim) {
        None => None,
        Some(title) if !title.is_empty() && title.chars().count() <= MAX_TITLE_CHARS => {
            Some(title.to_owned())
        }
        Some(_) => {
            return Err(ApiError::invalid_request(format!(
                "task.title must be 1-{MAX_TITLE_CHARS} characters"
            )));
        }
    };
    let agent = match field("agent")? {
        None => default_agent,
        Some(agent) if is_valid_id(agent) => agent,
        Some(_) => {
            return Err(ApiError::invalid_request(
                "task.agent must be 1-128 characters of [A-Za-z0-9_:.-]",
            ));
        }
    };
    let permission_mode = match field("permission_mode")? {
        None => None,
        Some(mode) if PERMISSION_MODES.contains(&mode) => Some(mode.to_owned()),
        Some(_) => {
            return Err(ApiError::invalid_request(
                "task.permission_mode must be plan, default, acceptEdits or bypassPermissions",
            ));
        }
    };
    let model = match field("model")? {
        None => None,
        Some(model) if is_valid_id(model) => Some(model.to_owned()),
        Some(_) => {
            return Err(ApiError::invalid_request(
                "task.model must be 1-128 characters of [A-Za-z0-9_:.-]",
            ));
        }
    };
    Ok(Some(Task {
        prompt: prompt.to_owned(),
        files,
        title,
        agent: agent.to_owned(),
        permission_mode,
        model,
    }))
}

fn derived(parts: &[&str]) -> String {
    Sha256::digest(parts.join("\n").as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The launch of one workspace: its thread, its first task and the idempotency key of the
/// thread's create, all derived from the org and the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchIds {
    pub thread_id: String,
    pub task_id: String,
    pub idempotency_key: String,
}

pub fn launch_ids(org_id: &str, workspace_id: &str) -> LaunchIds {
    LaunchIds {
        thread_id: format!(
            "th_{}",
            derived(&["workspace-launch", org_id, workspace_id])
        ),
        task_id: format!("tk_{}", derived(&["workspace-task", org_id, workspace_id])),
        idempotency_key: format!(
            "workspace.{}",
            derived(&["workspace-key", org_id, workspace_id])
        ),
    }
}

/// Where a task's agent starts (M4-016a): inside the repo when the workspace has exactly one, so
/// the agent reads the repo's own AGENTS.md or CLAUDE.md and writes where the pull request is
/// made from; `/workspace` with none or several. `repos` is the row's `repos` JSON. A `dir` that
/// is not one plain folder name is not used.
pub fn task_path(repos: Option<&str>) -> String {
    let dirs: Vec<String> = repos
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|repo| repo.get("dir").and_then(Value::as_str).map(str::to_owned))
        .collect();
    match dirs.as_slice() {
        [dir]
            if !dir.is_empty()
                && dir != "."
                && dir != ".."
                && dir
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) =>
        {
            format!("{WORKSPACE_PATH}/{dir}")
        }
        _ => WORKSPACE_PATH.to_owned(),
    }
}

/// The `POST /v1/threads` body of the launch: the sandbox machine, `path` as it is
/// (`same_dir`, [`task_path`]), and the prompt, then its files, as the first task.
pub fn thread_body(task: &Task, machine_id: &str, task_id: &str, path: &str) -> Value {
    let mut parts = vec![json!({ "type": "text", "text": task.prompt })];
    parts.extend(task.files.iter().cloned());
    let mut body = json!({
        "machine_id": machine_id,
        "agent": task.agent,
        "workspace": { "path": path, "spawn": "same_dir" },
        "prompt": {
            "task_id": task_id,
            "parts": parts,
        },
    });
    if let Some(title) = &task.title {
        body["title"] = json!(title);
    }
    if let Some(mode) = &task.permission_mode {
        body["permission_mode"] = json!(mode);
    }
    if let Some(model) = &task.model {
        body["model"] = json!(model);
    }
    body
}

/// The thread a launch made: `{thread_id, task_id}` in the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    pub thread_id: String,
    pub task_id: String,
}

/// Makes the thread of the workspace's pending task, if it has one, on its sandbox machine (which
/// a start has just registered), then clears the task. `None`: there was no task. The caller is
/// the workspace's admin, who becomes the task's author. `context_at` is the time (epoch
/// milliseconds) when shared context is on (CTX-001): the task then starts with the note of what
/// is kept for its repos.
pub async fn launch(
    db: &impl Db,
    threads: &impl Threads,
    caller: &Principal,
    workspace_id: &str,
    request_id: &str,
    context_at: Option<i64>,
) -> Result<Option<Launched>, ApiError> {
    let failed = |error: crate::db::DbError| ApiError::internal(format!("workspaces: {error}"));
    let rows = db
        .query(
            "SELECT pending_task, public_repos, repos FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud'",
            &[workspace_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let Some(text) = rows
        .first()
        .and_then(|row| row.get("pending_task"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    let task: Task = serde_json::from_str(text)
        .map_err(|error| ApiError::internal(format!("workspaces: stored task: {error}")))?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    let ids = launch_ids(&caller.org_id, workspace_id);
    let path = task_path(
        rows.first()
            .and_then(|row| row.get("repos"))
            .and_then(Value::as_str),
    );
    let mut body = thread_body(&task, &machine_id, &ids.task_id, &path);
    if task.permission_mode.is_none() {
        let public = rows.first().is_none_or(super::no_questions::public_of);
        body["permission_mode"] = json!(super::no_questions::mode_for(public));
    }
    crate::dispatch::claim_thread(
        db,
        caller,
        &ids.thread_id,
        &machine_id,
        &body,
        "thread.create",
        request_id,
    )
    .await?;
    // A task never waits on its note: without one it starts as it always did.
    let _ = crate::context::note::attach(
        db,
        &caller.org_id,
        &ids.thread_id,
        &machine_id,
        &mut body,
        context_at.is_some(),
        context_at.unwrap_or_default(),
    )
    .await;
    threads
        .create(&ids.thread_id, &body, &caller.actor(), &ids.idempotency_key)
        .await?;
    db.execute(
        "UPDATE workspaces SET pending_task = NULL, launch_thread_id = ? WHERE id = ?",
        &[Param::Text(ids.thread_id.clone()), workspace_id.into()],
    )
    .await
    .map_err(failed)?;
    Ok(Some(Launched {
        thread_id: ids.thread_id,
        task_id: ids.task_id,
    }))
}

/// After a create or start: a workspace that started launches its pending task ([`launch`]),
/// and the answer gains `thread_id` and `task_id` (and the workspace its `launch_thread_id`). A
/// launch that fails leaves the workspace running and its task stored, and the answer says why in
/// `launch_error`; stopping the workspace and starting it again tries once more. A queued
/// workspace keeps its task for the start that admits it.
pub async fn launch_started(
    db: &impl Db,
    threads: &impl Threads,
    caller: &Principal,
    workspace_id: &str,
    created: super::Created,
    request_id: &str,
    context_at: Option<i64>,
) -> super::Created {
    let super::Created::Started(mut out) = created else {
        return created;
    };
    match launch(db, threads, caller, workspace_id, request_id, context_at).await {
        Ok(Some(launched)) => {
            out["thread_id"] = json!(launched.thread_id);
            out["task_id"] = json!(launched.task_id);
            if out["workspace"].is_object() {
                out["workspace"]["launch_thread_id"] = json!(launched.thread_id);
            }
        }
        Ok(None) => {}
        Err(error) => out["launch_error"] = error.body(),
    }
    super::Created::Started(out)
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_one_repo_task_starts_in_its_repo_and_others_in_the_workspace() {
        let one = r#"[{"repo":"acme/api","branch":"main","dir":"api","work_branch":"sm/x"}]"#;
        assert_eq!(task_path(Some(one)), "/workspace/api");
        let two = r#"[{"repo":"acme/api","dir":"api"},{"repo":"acme/web","dir":"web"}]"#;
        assert_eq!(task_path(Some(two)), WORKSPACE_PATH);
        assert_eq!(task_path(Some("[]")), WORKSPACE_PATH);
        assert_eq!(task_path(None), WORKSPACE_PATH);
        assert_eq!(task_path(Some("not json")), WORKSPACE_PATH);
        for bad in ["..", ".", "", "a/b", "../etc"] {
            let row = format!(r#"[{{"repo":"acme/api","dir":"{bad}"}}]"#);
            assert_eq!(task_path(Some(&row)), WORKSPACE_PATH, "{bad}");
        }
    }

    use super::*;

    #[test]
    fn a_missing_or_null_task_is_none() {
        assert_eq!(parse_task(None).unwrap(), None);
        assert_eq!(parse_task(Some(&Value::Null)).unwrap(), None);
    }

    #[test]
    fn the_agent_defaults_and_the_rest_is_kept() {
        let task = parse_task(Some(&json!({ "prompt": "fix it", "title": " Fix " })))
            .unwrap()
            .unwrap();
        assert_eq!(task.agent, DEFAULT_AGENT);
        assert_eq!(task.title.as_deref(), Some("Fix"));
        assert_eq!(task.permission_mode, None);
        assert_eq!(task.model, None);
        assert!(thread_body(&task, "mch_1", "tk_1", WORKSPACE_PATH)["model"].is_null());
        let task = parse_task(Some(
            &json!({ "prompt": "p", "model": "claude-sonnet-5-6" }),
        ))
        .unwrap()
        .unwrap();
        let body = thread_body(&task, "mch_1", "tk_1", WORKSPACE_PATH);
        assert_eq!(body["model"], "claude-sonnet-5-6");
    }

    fn photo() -> Value {
        json!({ "type": "file", "name": "photo.png", "mime_type": "image/png", "size": 12,
                "url": "https://hub.test/v1/attachments/att_1/content?sig=x" })
    }

    #[test]
    fn the_files_go_after_the_words_and_survive_the_row() {
        let task = parse_task(Some(&json!({ "prompt": "see", "files": [photo()] })))
            .unwrap()
            .unwrap();
        let kept: Task = serde_json::from_str(&serde_json::to_string(&task).unwrap()).unwrap();
        assert_eq!(kept, task);
        let body = thread_body(&kept, "mch_1", "tk_1", WORKSPACE_PATH);
        assert_eq!(
            body["prompt"]["parts"],
            json!([{ "type": "text", "text": "see" }, photo()])
        );
        // What passes the check here is a part the Thread DO reads.
        let mut hashed = photo();
        hashed["sha256"] = json!("ab");
        for part in [photo(), hashed] {
            assert!(is_file_part(&part), "{part}");
            serde_json::from_value::<protocol::tunnel::ContentPart>(part).unwrap();
        }
        // A task stored before there were files still reads.
        let old: Task = serde_json::from_str(r#"{"prompt":"go","agent":"teumi"}"#).unwrap();
        assert!(old.files.is_empty());
    }

    #[test]
    fn bad_tasks_are_invalid() {
        let long = "x".repeat(PROMPT_MAX_BYTES + 1);
        for bad in [
            json!("fix it"),
            json!({}),
            json!({ "prompt": "" }),
            json!({ "prompt": "   " }),
            json!({ "prompt": long }),
            json!({ "prompt": 3 }),
            json!({ "prompt": "p", "files": "photo.png" }),
            json!({ "prompt": "p", "files": [{ "type": "text", "text": "x" }] }),
            json!({ "prompt": "p", "files": [{ "type": "file", "name": "photo.png" }] }),
            json!({ "prompt": "p", "files": [{ "type": "file", "name": "a", "mime_type": "a/b", "url": "https://x", "size": "1" }] }),
            json!({ "prompt": "p", "files": vec![photo(); FILES_MAX + 1] }),
            json!({ "prompt": "p", "agent": "" }),
            json!({ "prompt": "p", "agent": "bad agent" }),
            json!({ "prompt": "p", "permission_mode": "yolo" }),
            json!({ "prompt": "p", "model": "" }),
            json!({ "prompt": "p", "model": "the best one" }),
            json!({ "prompt": "p", "title": "" }),
            json!({ "prompt": "p", "title": "t".repeat(MAX_TITLE_CHARS + 1) }),
        ] {
            let error = parse_task(Some(&bad)).expect_err(&bad.to_string());
            assert_eq!(
                (error.status, error.code),
                (400, "invalid_request"),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_ids_are_stable_per_workspace_and_valid() {
        let a = launch_ids("org_a", "ws_1");
        assert_eq!(a, launch_ids("org_a", "ws_1"));
        assert_ne!(a.thread_id, launch_ids("org_b", "ws_1").thread_id);
        assert!(is_valid_id(&a.thread_id) && is_valid_id(&a.task_id));
        assert!(crate::threads::valid_idempotency_key(&a.idempotency_key));
    }
}
