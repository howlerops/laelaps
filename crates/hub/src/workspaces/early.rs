//! A cloud workspace started while its person still types the task (M7-020). Jacob, Jan 1: "Build
//! the early start".
//!
//! Most of a new task's wait is its workspace's: the container, the copied sign-ins and the clones.
//! None of that needs the words, so the app asks for it at the first ones (`POST
//! /v1/workspaces/early`, the create's body with no name and no task) and the create that follows
//! takes the workspace that is already there.
//!
//! - **Before the task nothing runs in it.** No thread, no agent, no model call, no branch on GitHub.
//! - **It fits or it isn't used.** The create checks its body as always ([`super::create::check`]) and
//!   takes the early workspace only when everything but the name and the words is the same
//!   ([`super::create::Checked::shape`]). Otherwise it makes one as it always did.
//! - **It is that person's alone,** one at a time (a unique index), and shown nowhere until a task
//!   has it: not among the workspaces, not among the machines.
//! - **The clone is made new again.** The runner fetches and starts the work branch, named after the
//!   task, from the newest commit when the task comes ([`BRANCH_SCRIPT`], `sidecar::repo::settle`).
//!   A runner that can't ([`FEATURE`]) never has its workspace taken.
//! - **Nobody took it:** [`KEEP_MS`] after it was last asked for, or as soon as another replaces it,
//!   it is let go. The sweep, every minute ([`left`], then [`archive`]), stops and archives it as a
//!   delete does, backups and all, and tries again until that worked.
//!
//! [`ready`] and [`take`] are both guarded by the row's `early`, so a sweep and a create that meet
//! can't both have it.

use serde_json::{Value, json};

use super::create::{Checked, Created, create_checked, db_failure, row, to_json};
use super::{Limits, stop};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, Param, Role};
use crate::threads::ApiError;
use crate::workspace_do::credential::{SandboxMachines, sandbox_machine_id};
use crate::workspace_do::{ExecRequest, TouchRequest, WorkspaceControl, WorkspaceState};

/// `workspaces.early` of one that waits for its task.
pub const WANTED: &str = "wanted";
/// `workspaces.early` of one that nobody took, until and after it is archived.
pub const GOING: &str = "going";
/// How long one is kept after it was last asked for. The app asks again while the person types.
/// Shorter than the workspace's own sleep, so one that nobody takes is gone before it would sleep.
pub const KEEP_MS: i64 = 5 * 60 * 1000;
/// Most that one person's typing may start in [`BURST_MS`]: after that a task starts the ordinary way.
pub const BURST: i64 = 8;
pub const BURST_MS: i64 = 10 * 60 * 1000;
/// How long a create waits for one that is still starting, from when that one began: the longest a
/// container's start takes (`START_WAIT_MS` of the Workspace Worker), and the runner's hello.
pub const READY_LIMIT_MS: i64 = 75_000;
/// The feature in a runner's hello that says it takes the work branch from [`BRANCH_SCRIPT`]'s file.
pub const FEATURE: &str = "launch_branch";
/// Most that one sweep archives.
const SWEEP: i64 = 20;

/// Leaves the task's work branch (`$1`) where the runner looks for it before the first task
/// (`runner::launch_branch::FILE`, in its state folder). Written whole or not at all, and the
/// runner's own.
pub const BRANCH_SCRIPT: &str = "f=/home/runner/.sm/launch-branch; \
    install -o runner -g runner -m 0600 /dev/null \"$f.new\" && printf '%s' \"$1\" > \"$f.new\" && mv -f \"$f.new\" \"$f\"";

/// What a workspace's row says of its early start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Early {
    /// What it was made from ([`Checked::shape`], hashed).
    pub key: String,
    /// When it was last asked for.
    pub at_ms: i64,
}

fn key_of(checked: &Checked) -> String {
    crate::machines::credential::hash(&checked.shape())
}

/// What asking for one came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Began {
    /// It started and waits for the task.
    Started,
    /// The one that is there already (or starting) fits: it is kept longer.
    Kept(String),
    /// None was started: the account is full, this person's typing started many already, or the
    /// image is an older one.
    Not,
}

/// The body `POST /v1/workspaces/early` is checked with: a create's, with no task and a name of no
/// consequence.
pub fn body(asked: &Value) -> Value {
    let mut body = asked.clone();
    if let Some(fields) = body.as_object_mut() {
        fields.remove("task");
        fields.insert("name".to_owned(), json!("early"));
    }
    body
}

/// The caller's workspace that waits for a task: its id and what it was made from.
async fn waiting(
    db: &impl Db,
    caller: &Principal,
) -> Result<Option<(String, String, String)>, ApiError> {
    let rows = db
        .query(
            "SELECT id, early_key, run_state FROM workspaces \
             WHERE org_id = ? AND owner_user_id = ? AND early = 'wanted' AND status = 'active'",
            &[
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    Ok(rows.first().map(|row| {
        let text = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        (text("id"), text("early_key"), text("run_state"))
    }))
}

async fn asked_again(db: &impl Db, id: &str, now_ms: i64) -> Result<bool, ApiError> {
    db.execute(
        "UPDATE workspaces SET early_at = ? WHERE id = ? AND early = 'wanted'",
        &[Param::Int(now_ms), id.into()],
    )
    .await
    .map(|changed| changed > 0)
    .map_err(db_failure)
}

/// The caller's words are gone, or go elsewhere: what was started for them is let go (the next
/// sweep archives it). `DELETE /v1/workspaces/early`. Whether there was one.
pub async fn let_go(db: &impl Db, caller: &Principal) -> Result<bool, ApiError> {
    db.execute(
        "UPDATE workspaces SET early = 'going' \
         WHERE org_id = ? AND owner_user_id = ? AND early = 'wanted'",
        &[
            caller.org_id.as_str().into(),
            caller.user_id.as_str().into(),
        ],
    )
    .await
    .map(|changed| changed > 0)
    .map_err(db_failure)
}

/// `POST /v1/workspaces/early`: starts the workspace `checked` asks for ahead of its task, unless
/// the caller has one that fits. One that doesn't fit is let go. `workspace` is the Workspace DO of
/// `workspace_id`. Admin, as the create.
#[allow(clippy::too_many_arguments)]
pub async fn begin<M, W>(
    db: &impl Db,
    machines: &M,
    workspace: &W,
    caller: &Principal,
    mut checked: Checked,
    limits: Limits,
    sources: crate::credentials::Sources<'_>,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
) -> Result<Began, ApiError>
where
    M: SandboxMachines,
    W: WorkspaceControl,
{
    if !checked.can_start_early() {
        return Err(ApiError::invalid_request(
            "a full copy and a build of an idea start with their task",
        ));
    }
    let at_ms = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let early = Early {
        key: key_of(&checked),
        at_ms,
    };
    if let Some((id, key, run_state)) = waiting(db, caller).await? {
        if key == early.key && run_state != "stopped" && asked_again(db, &id, early.at_ms).await? {
            return Ok(Began::Kept(id));
        }
        let_go(db, caller).await?;
    }
    if !image_takes_a_branch(db, &caller.org_id).await?
        || started_lately(db, caller, at_ms).await? >= BURST
    {
        return Ok(Began::Not);
    }
    checked.name = format!("early {workspace_id}")
        .chars()
        .map(|c| if c == ' ' || c == '_' { '-' } else { c })
        .take(64)
        .collect();
    let made = create_checked(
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
        Some(&early),
    )
    .await;
    match made {
        Ok(Created::Started(_)) => Ok(Began::Started),
        // No room: a task may wait in the queue, but nothing waits there for words.
        Ok(Created::Queued { .. }) => {
            db.execute(
                "UPDATE workspaces SET early = 'going', run_state = 'stopped', queued_at = NULL \
                 WHERE id = ? AND early = 'wanted'",
                &[workspace_id.into()],
            )
            .await
            .map_err(db_failure)?;
            Ok(Began::Not)
        }
        // Two asks at the same moment: the other one's is starting.
        Err(error) if error.status == 409 && error.code == "conflict" => Ok(Began::Not),
        Err(error) => {
            db.execute(
                "UPDATE workspaces SET early = 'going' WHERE id = ? AND early = 'wanted'",
                &[workspace_id.into()],
            )
            .await
            .map_err(db_failure)?;
            Err(error)
        }
    }
}

/// Whether the org's default image is one whose runner takes the task's branch ([`FEATURE`]): a
/// workspace on it, or on an image registered before it, has said so. On an older one nothing starts
/// early, as no task could have it.
async fn image_takes_a_branch(db: &impl Db, org_id: &str) -> Result<bool, ApiError> {
    db.query(
        "SELECT 1 AS yes FROM image_versions d \
         JOIN image_versions v ON v.org_id = d.org_id AND v.created_at <= d.created_at \
         JOIN workspaces w ON w.org_id = v.org_id AND w.image_tag = v.tag \
         JOIN machines m ON m.org_id = w.org_id AND m.name = 'sandbox ' || w.id \
         WHERE d.org_id = ? AND d.is_default = 1 AND m.capabilities LIKE ? LIMIT 1",
        &[org_id.into(), Param::Text(format!("%\"{FEATURE}\"%"))],
    )
    .await
    .map(|rows| !rows.is_empty())
    .map_err(db_failure)
}

async fn started_lately(db: &impl Db, caller: &Principal, now_ms: i64) -> Result<i64, ApiError> {
    let rows = db
        .query(
            "SELECT COUNT(*) AS n FROM workspaces \
             WHERE org_id = ? AND owner_user_id = ? AND early = 'going' AND early_at > ?",
            &[
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
                Param::Int(now_ms - BURST_MS),
            ],
        )
        .await
        .map_err(db_failure)?;
    Ok(rows
        .first()
        .and_then(|row| row.get("n"))
        .and_then(Value::as_i64)
        .unwrap_or(0))
}

/// The caller's early workspace that the create `checked` could take, kept for it meanwhile.
pub async fn fitting(
    db: &impl Db,
    caller: &Principal,
    checked: &Checked,
    now_ms: i64,
) -> Result<Option<String>, ApiError> {
    if !checked.can_start_early() {
        return Ok(None);
    }
    match waiting(db, caller).await? {
        Some((id, key, _)) if key == key_of(checked) && asked_again(db, &id, now_ms).await? => {
            Ok(Some(id))
        }
        _ => Ok(None),
    }
}

/// How far an early workspace is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its runner is there.
    Ready,
    /// Still starting, for so long (ms).
    Starting(i64),
    /// It didn't start, somebody let it go, or its runner is of an older image.
    Gone,
}

/// How far the early workspace `id` is, from what the hub's own rows say.
pub async fn ready(db: &impl Db, org_id: &str, id: &str, now_ms: i64) -> Result<State, ApiError> {
    let machine_id = sandbox_machine_id(org_id, id);
    let rows = db
        .query(
            "SELECT w.run_state, CAST(strftime('%s', w.created_at) AS INTEGER) AS began, \
             (SELECT m.capabilities FROM machines m WHERE m.id = ? AND m.org_id = w.org_id) AS said \
             FROM workspaces w WHERE w.id = ? AND w.org_id = ? AND w.early = 'wanted'",
            &[machine_id.as_str().into(), id.into(), org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(State::Gone);
    };
    if row.get("run_state").and_then(Value::as_str) == Some("stopped") {
        return Ok(State::Gone);
    }
    if let Some(said) = row.get("said").and_then(Value::as_str) {
        let features = serde_json::from_str::<Value>(said).unwrap_or_default();
        let takes = features["features"]
            .as_array()
            .is_some_and(|list| list.iter().any(|f| f == FEATURE));
        return Ok(if takes { State::Ready } else { State::Gone });
    }
    let began = row.get("began").and_then(Value::as_i64).unwrap_or(0) * 1000;
    Ok(match now_ms - began {
        age if age >= READY_LIMIT_MS => State::Gone,
        age => State::Starting(age.max(0)),
    })
}

/// Gives the early workspace `id` to the create `checked`: from here on it is the workspace that
/// create asked for, with its name, its branch and its task, which the caller launches as always
/// ([`super::launch::launch_started`]). `None` when it can't be had (it was let go, or its
/// container is gone): the create then makes one. `409` when the name is taken, as for any create.
pub async fn take(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    checked: &Checked,
    id: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<Option<Created>, ApiError> {
    caller.require(Role::Admin)?;
    let repos = checked.repos_for(&checked.name, id)?;
    // Both answers also say that the container is there.
    let there = match repos.first() {
        Some(plan) => workspace
            .exec(ExecRequest {
                cmd: ["sh", "-c", BRANCH_SCRIPT, "sh", plan.work_branch.as_str()]
                    .map(str::to_owned)
                    .to_vec(),
                env: None,
                cwd: None,
            })
            .await
            .is_ok_and(|done| done.exit_code == 0),
        None => workspace
            .touch(TouchRequest {})
            .await
            .is_ok_and(|touched| touched.state == WorkspaceState::Running),
    };
    if !there {
        return Ok(None);
    }
    let waited = db
        .query(
            "SELECT CAST(strftime('%s', created_at) AS INTEGER) AS began FROM workspaces WHERE id = ?",
            &[id.into()],
        )
        .await
        .map_err(db_failure)?
        .first()
        .and_then(|row| row.get("began").and_then(Value::as_i64))
        .map(|began| (now_ms / 1000 - began).max(0));
    let repos_text = (!repos.is_empty())
        .then(|| serde_json::to_string(&repos).unwrap_or_else(|_| "[]".to_owned()));
    let task_text = checked
        .task
        .as_ref()
        .and_then(|task| serde_json::to_string(task).ok());
    let taken = db
        .execute(
            "UPDATE workspaces SET early = NULL, early_at = NULL, early_key = NULL, name = ?, \
             repos = ?, pending_task = ?, created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ? AND org_id = ? AND owner_user_id = ? AND early = 'wanted' \
             AND run_state = 'running' AND status = 'active'",
            &[
                checked.name.as_str().into(),
                repos_text.map_or(Param::Null, Param::Text),
                task_text.map_or(Param::Null, Param::Text),
                id.into(),
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    if taken == 0 {
        return Ok(None);
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.early_taken",
            "workspace",
            id,
            request_id,
            json!({
                "name": checked.name,
                "task": checked.task.is_some(),
                // How long before the words were sent it had begun to start.
                "ahead_s": waited,
            }),
        ),
    )
    .await?;
    let row = row(db, &caller.org_id, id).await?;
    Ok(Some(Created::Started(json!({
        "workspace": to_json(&row),
        "runner": { "machine_id": sandbox_machine_id(&caller.org_id, id), "state": "running" },
    }))))
}

/// One early workspace to archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub org_id: String,
    pub id: String,
    owner: String,
}

impl Left {
    /// Who archives it: its owner, as the sweep has no person of its own.
    fn actor(&self) -> Principal {
        Principal {
            user_id: self.owner.clone(),
            device_id: String::new(),
            org_id: self.org_id.clone(),
            role: Role::Owner,
            display_name: String::new(),
            session_id: None,
        }
    }
}

/// Lets go of those nobody has asked for in [`KEEP_MS`], and answers the ones to archive.
pub async fn left(db: &impl Db, now_ms: i64) -> Result<Vec<Left>, ApiError> {
    db.execute(
        "UPDATE workspaces SET early = 'going' WHERE early = 'wanted' AND early_at <= ?",
        &[Param::Int(now_ms - KEEP_MS)],
    )
    .await
    .map_err(db_failure)?;
    let rows = db
        .query(
            "SELECT id, org_id, owner_user_id FROM workspaces \
             WHERE early = 'going' AND status != 'archived' ORDER BY early_at LIMIT ?",
            &[Param::Int(SWEEP)],
        )
        .await
        .map_err(db_failure)?;
    Ok(rows
        .iter()
        .map(|row| {
            let text = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            Left {
                org_id: text("org_id"),
                id: text("id"),
                owner: text("owner_user_id"),
            }
        })
        .collect())
}

/// Archives one that was let go: its container stops, its machine's credential ends, and what it
/// holds is deleted, as for any workspace a person deletes. It never had a task, so there is nothing
/// in it that isn't on GitHub.
pub async fn archive(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    left: &Left,
) -> Result<(), ApiError> {
    stop(
        db,
        machines,
        workspace,
        &left.actor(),
        &left.id,
        true,
        "early-sweep",
    )
    .await
    .map(drop)
}

/// `POST /v1/workspaces/{id}/early-wake`: whether the caller may have this workspace woken ahead of
/// the message they are typing, and its machine. Only its owner steers it, so only they wake it
/// (`403`); `None` for one that a message wouldn't wake either (stopped by hand, or archived).
pub async fn may_wake(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
) -> Result<Option<String>, ApiError> {
    caller.require(Role::Admin)?;
    let row = row(db, &caller.org_id, workspace_id).await?;
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    if text("owner_user_id") != Some(caller.user_id.as_str()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner may wake it: it works with that person's own sign-ins and access",
        ));
    }
    let wakes = text("status") == Some("active") && text("run_state") == Some("running");
    Ok(wakes.then(|| sandbox_machine_id(&caller.org_id, workspace_id)))
}

/// Whether `program` (`workspaces::terminal`) makes a new sign-in, which one started early would not
/// have: the caller's is let go then.
pub fn new_sign_in(program: &str) -> bool {
    matches!(
        program,
        "login" | "setup-token" | "forget-token" | "logout" | "codex-login"
    )
}

/// An org credential has a new value: whatever started early in the org holds the old one, so it is
/// let go.
pub async fn credential_changed(db: &impl Db, org_id: &str) -> Result<(), ApiError> {
    db.execute(
        "UPDATE workspaces SET early = 'going' WHERE org_id = ? AND early = 'wanted'",
        &[org_id.into()],
    )
    .await
    .map(drop)
    .map_err(db_failure)
}
