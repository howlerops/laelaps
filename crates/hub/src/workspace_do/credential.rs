//! The sandbox runner's short-lived machine credential (M1A-016).
//!
//! Before each start of a workspace with the runner as its main process, the hub mints a new
//! machine credential for that workspace's sandbox machine, gives only its hash to D1 and the
//! Machine DO (with an expiry), and passes the credential itself to the Workspace DO as the
//! container's `env`. Nothing here stores the credential in clear or returns it; the Workspace
//! DO passes `env` to the container and never stores it either.
//!
//! - **Rotated per start**: every start mints a new credential; the old one stops matching.
//! - **Short-lived**: it expires [`CREDENTIAL_TTL_MS`] after the start (the Machine DO refuses
//!   it afterwards); the next start mints a new one.
//! - **Revocable**: [`stop_runner`] stops the container and revokes the credential, and an admin
//!   can revoke the sandbox machine like any other (`DELETE /v1/machines/{id}`).
//!
//! The sandbox reaches the hub at [`SANDBOX_HUB_URL`]: the Workspace Worker intercepts that
//! hostname and forwards it to the hub over its `HUB` service binding.

use std::collections::BTreeMap;
use std::future::Future;

use serde_json::{Value, json};

use super::{
    InstanceType, SecretEnv, StartMode, StartRequest, StartResponse, StopRequest, WakeRequest,
    WorkspaceControl, WorkspaceError, valid_workspace_id,
};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::credentials::Sources;
use crate::db::{Db, DbError, Role};
use crate::machines::credential::{hash, new_credential};
use crate::secrets::envelope::Keyring;
use crate::threads::ApiError;

/// How long a sandbox runner's credential works after its start: 12 hours.
pub const CREDENTIAL_TTL_MS: u64 = 12 * 60 * 60 * 1000;

/// The hub's URL as the sandbox sees it.
pub const SANDBOX_HUB_URL: &str = "http://hub.internal";

/// The `machines.kind` of a sandbox runner.
pub const SANDBOX_KIND: &str = "sandbox";

/// The environment variable names the runner reads (`crates/runner/src/host.rs`).
pub const HUB_URL_ENV: &str = "SM_HUB_URL";
pub const MACHINE_ID_ENV: &str = "SM_MACHINE_ID";
pub const MACHINE_CREDENTIAL_ENV: &str = "SM_MACHINE_CREDENTIAL";
/// The workspace id, so the runner can name its workspace in the checkpoint route (M1A-012).
pub const WORKSPACE_ID_ENV: &str = "SM_WORKSPACE_ID";

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', 'now')";
const MAX_NAME_CHARS: usize = 128;

/// A sandbox machine's new credential, as the Machine DO is told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rotation<'a> {
    pub machine_id: &'a str,
    pub org_id: &'a str,
    pub credential_hash: &'a str,
    pub paired_user_id: &'a str,
    /// When the credential stops working (ms since the epoch).
    pub expires_ms: u64,
    /// The workspace the machine runs in: the DO keeps it awake while the runner works.
    pub workspace_id: &'a str,
    /// Keep the runner's resume token (a wake from sleep) rather than clear it (a fresh start).
    pub keep_resume: bool,
}

/// What the sandbox flow needs from the Machine DO.
pub trait SandboxMachines {
    /// Gives the machine a new credential hash that stops working at `expires_ms`, replacing an
    /// earlier one (and lifting an earlier revoke). Creates the object's state on first use.
    fn rotate(&self, rotation: &Rotation<'_>) -> impl Future<Output = Result<(), ApiError>>;

    /// Revokes the machine: its credential stops working and a live tunnel closes.
    fn revoke(&self, machine_id: &str) -> impl Future<Output = Result<(), ApiError>>;
}

/// The sandbox machine of `workspace_id` in `org_id`: `mch_ws_` and 24 hex characters of the
/// SHA-256 of both, so the same workspace always gets the same machine and two orgs never share
/// one (Machine DOs are named by machine id across the whole hub).
pub fn sandbox_machine_id(org_id: &str, workspace_id: &str) -> String {
    let digest = hash(&format!("{org_id}\n{workspace_id}"));
    format!("mch_ws_{}", &digest[..24])
}

/// The name of `workspace_id`'s Workspace DO in `org_id`. The namespace is the whole hub's, so
/// the org is part of the name, as it is of the sandbox machine id.
pub fn workspace_object(org_id: &str, workspace_id: &str) -> String {
    format!("{org_id}:{workspace_id}")
}

/// The container env of a runner start. The credential appears here and nowhere else.
pub fn runner_env(machine_id: &str, credential: &str, workspace_id: &str) -> SecretEnv {
    SecretEnv(BTreeMap::from([
        (HUB_URL_ENV.to_owned(), SANDBOX_HUB_URL.to_owned()),
        (MACHINE_ID_ENV.to_owned(), machine_id.to_owned()),
        (MACHINE_CREDENTIAL_ENV.to_owned(), credential.to_owned()),
        (WORKSPACE_ID_ENV.to_owned(), workspace_id.to_owned()),
    ]))
}

/// Adds the workspace's repo plan (M4-003, `SM_REPOS`), its launch thread (M4-007b,
/// `SM_LAUNCH_THREAD`) and the model keys its outbound handler injects (M4-009d, `SM_EDGE_KEYS`:
/// provider names only), which hold no credential, to an env.
fn with_repos(
    mut env: SecretEnv,
    plan: crate::workspaces::repos::RunnerPlan,
    credentials: &[crate::workspace_do::CredentialRule],
) -> SecretEnv {
    if let Some(keys) = crate::workspaces::claude_key::edge_keys(credentials) {
        env.0.insert(
            crate::workspaces::claude_key::EDGE_KEYS_ENV.to_owned(),
            keys.to_owned(),
        );
    }
    if let Some(repos) = plan.repos {
        env.0
            .insert(crate::workspaces::repos::REPOS_ENV.to_owned(), repos);
    }
    if plan.credential_check_off {
        env.0.insert(
            crate::workspaces::repos::CREDENTIAL_CHECK_ENV.to_owned(),
            "off".to_owned(),
        );
    }
    if plan.test_model {
        env.0.insert(
            crate::workspaces::repos::TEST_MODEL_ENV.to_owned(),
            "1".to_owned(),
        );
    }
    if let Some(thread) = plan.launch_thread {
        env.0.insert(
            crate::workspaces::launch::LAUNCH_THREAD_ENV.to_owned(),
            thread,
        );
    }
    env
}

/// A started sandbox runner: its machine, when its credential expires and the DO's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerStart {
    pub machine_id: String,
    pub expires_ms: u64,
    pub start: StartResponse,
}

impl RunnerStart {
    /// The API answer. It holds no credential.
    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "machine_id": self.machine_id,
            "credential_expires_ms": self.expires_ms,
            "state": self.start.state,
            "image": self.start.image,
            "instance": self.start.instance,
        });
        // M4-008d: whether the source's settings files came, counts only.
        if let Some(setup) = self.start.setup {
            out["setup"] = json!(setup);
        }
        // M4-013a: how many of the source's directories a fork restored.
        if let Some(forked) = self.start.forked {
            out["forked"] = json!(forked);
        }
        out
    }
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("sandbox machine: {error}"))
}

fn workspace_failure(error: WorkspaceError) -> ApiError {
    let status = error.code.http_status();
    ApiError::new(status, error.code.as_str(), error.message)
}

/// A new credential for `workspace_id`'s sandbox machine, already given to D1 and the Machine DO.
struct Issued {
    machine_id: String,
    credential: String,
    expires_ms: u64,
}

/// Mints a credential for the workspace's sandbox machine (creating its `machines` row, kind
/// `sandbox`, on first use) and gives the Machine DO its hash with an expiry. `keep_resume`
/// keeps the runner's resume token (a wake from sleep, M0-011).
async fn issue(
    db: &impl Db,
    machines: &impl SandboxMachines,
    caller: &Principal,
    workspace_id: &str,
    now_ms: u64,
    keep_resume: bool,
) -> Result<Issued, ApiError> {
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    let credential = new_credential()?;
    let credential_hash = hash(&credential);
    let expires_ms = now_ms.saturating_add(CREDENTIAL_TTL_MS);
    let existing = crate::machines::admin::find(db, &caller.org_id, &machine_id).await?;
    match existing {
        Some(row) if row.kind != SANDBOX_KIND => {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("machine {machine_id} is not a sandbox machine"),
            ));
        }
        Some(_) => {
            db.execute(
                "UPDATE machines SET credential_hash = ?, revoked_at = NULL WHERE id = ? AND org_id = ?",
                &[
                    credential_hash.as_str().into(),
                    machine_id.as_str().into(),
                    caller.org_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        }
        None => {
            let name: String = format!("sandbox {workspace_id}")
                .chars()
                .take(MAX_NAME_CHARS)
                .collect();
            db.execute(
                "INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES (?, ?, ?, ?, ?)",
                &[
                    machine_id.as_str().into(),
                    caller.org_id.as_str().into(),
                    name.as_str().into(),
                    SANDBOX_KIND.into(),
                    credential_hash.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        }
    }
    machines
        .rotate(&Rotation {
            machine_id: &machine_id,
            org_id: &caller.org_id,
            credential_hash: &credential_hash,
            paired_user_id: &caller.user_id,
            expires_ms,
            workspace_id,
            keep_resume,
        })
        .await?;
    Ok(Issued {
        machine_id,
        credential,
        expires_ms,
    })
}

/// The GitHub App refresh grant for `credentials`, tied to the machine credential just issued.
fn refresh_grant(
    sources: Sources<'_>,
    credentials: &[crate::workspace_do::CredentialRule],
    caller: &Principal,
    workspace_id: &str,
    issued: &Issued,
) -> Option<crate::github::app::RefreshGrant> {
    crate::credentials::refresh_grant_for(
        sources,
        credentials,
        &caller.org_id,
        workspace_id,
        &issued.machine_id,
        &hash(&issued.credential),
        issued.expires_ms,
    )
}

/// After a failed start or wake the new credential went nowhere useful: make sure it never works.
async fn revoke_quietly(
    db: &impl Db,
    machines: &impl SandboxMachines,
    org_id: &str,
    machine_id: &str,
) {
    let _ = machines.revoke(machine_id).await;
    let _ = mark_revoked(db, org_id, machine_id).await;
}

fn check_admin(caller: &Principal, workspace_id: &str) -> Result<(), ApiError> {
    caller.require(Role::Admin)?;
    if !valid_workspace_id(workspace_id) {
        return Err(ApiError::invalid_request(
            "workspace id must be 1 to 128 of [A-Za-z0-9_.-]",
        ));
    }
    Ok(())
}

/// The image a runner start asks the Workspace DO for. A tag registered in the org's image
/// versions (M4-001) goes as its digest (`sha256:…`), which the Workspace Worker pins to the
/// image CI pushed (`workers/workspace/src/sandbox.ts`, `resolveImage`); no image is the org's
/// default version. Anything else (a name in the Worker's image map, such as `workspace`) goes
/// unchanged, and the Worker refuses what it cannot resolve (`400 invalid_argument`).
async fn runner_image(db: &impl Db, org_id: &str, image: Option<&str>) -> Result<String, ApiError> {
    let version = match image {
        Some(tag) => crate::images::find(db, org_id, tag).await?,
        None => Some(
            crate::images::default_version(db, org_id)
                .await?
                .ok_or_else(|| {
                    ApiError::invalid_request("image is required: the org has no default image")
                })?,
        ),
    };
    Ok(match version {
        Some(version) => version["digest"].as_str().unwrap_or_default().to_owned(),
        None => image.unwrap_or_default().to_owned(),
    })
}

/// Starts `workspace_id` with the runner as its main process: mints a new credential for the
/// workspace's sandbox machine (creating its `machines` row, kind `sandbox`, on first use),
/// gives the Machine DO its hash with an expiry, and starts the container with the credential
/// in `env`. `sleep_after_ms` is how long the workspace may sit idle before it sleeps (M0-011;
/// `None` is the DO's default, 0 never sleeps). `image` is a registered tag, a name in the
/// Workspace Worker's image map, or `None` for the org's default ([`runner_image`]). If the start
/// fails, the new credential is revoked at once. Admin only.
#[allow(clippy::too_many_arguments)]
pub async fn start_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    image: Option<&str>,
    instance: Option<InstanceType>,
    sleep_after_ms: Option<u64>,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerStart, ApiError> {
    let options = RunnerOptions {
        image,
        instance,
        sleep_after_ms,
        egress: None,
        keys: None,
        github: None,
        login_from: None,
        borrow_chatgpt: false,
        copy_setup: false,
        fork_from: None,
    };
    start_runner_with(
        db,
        machines,
        workspace,
        caller,
        workspace_id,
        options,
        now_ms,
        request_id,
    )
    .await
}

/// How a runner start sets up the sandbox ([`start_runner_with`]).
#[derive(Debug, Clone, Default)]
pub struct RunnerOptions<'a> {
    pub image: Option<&'a str>,
    pub instance: Option<InstanceType>,
    pub sleep_after_ms: Option<u64>,
    /// The workspace's egress allowlist (M4-002); `None` keeps what the DO has.
    pub egress: Option<Vec<String>>,
    /// The master keys, to decrypt the org credentials bound to the workspace (M4-004). `None`
    /// fails a start whose workspace has such a binding.
    pub keys: Option<&'a Keyring>,
    /// The GitHub App, for the workspace's `github_app` bindings (M6-001b). `None` fails a start
    /// whose workspace has such a binding (`503`).
    pub github: Option<&'a dyn crate::github::app::AppTokens>,
    /// The DO name of the workspace whose Claude login this start copies (M4-008c), checked by
    /// the caller (`workspaces::login`).
    pub login_from: Option<String>,
    /// With `login_from` (M4-009b): the start also borrows the source's ChatGPT session.
    pub borrow_chatgpt: bool,
    /// With `login_from` (M4-008d): the start also copies the source's settings files.
    pub copy_setup: bool,
    /// The DO name of the workspace whose files this start copies first (M4-013a), checked by
    /// the caller (`workspaces::login::owned_fork_source`).
    pub fork_from: Option<String>,
}

/// [`start_runner`] with the egress allowlist too (M4-002, `workspaces::create`).
#[allow(clippy::too_many_arguments)]
pub async fn start_runner_with(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    options: RunnerOptions<'_>,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerStart, ApiError> {
    let RunnerOptions {
        image,
        instance,
        sleep_after_ms,
        egress,
        keys,
        github,
        login_from,
        borrow_chatgpt,
        copy_setup,
        fork_from,
    } = options;
    let sources = Sources {
        keys,
        github,
        ..Sources::default()
    };
    check_admin(caller, workspace_id)?;
    let image = runner_image(db, &caller.org_id, image).await?;
    // The credentials the outbound handler injects (M4-004), resolved before anything is minted.
    let credentials =
        crate::credentials::resolve(db, sources, &caller.org_id, workspace_id, now_ms).await?;
    let repos = crate::workspaces::repos::env_value(db, &caller.org_id, workspace_id).await?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_start",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id, "image": &image }),
        ),
    )
    .await?;
    let issued = issue(db, machines, caller, workspace_id, now_ms, false).await?;
    let credential_refresh = refresh_grant(sources, &credentials, caller, workspace_id, &issued);
    let credential_check = repos.credential_check_off.then_some(false);
    let request = StartRequest {
        image,
        instance,
        mode: Some(StartMode::Runner),
        env: Some(with_repos(
            runner_env(&issued.machine_id, &issued.credential, workspace_id),
            repos,
            &credentials,
        )),
        sleep_after_ms,
        egress,
        credentials: (!credentials.is_empty()).then_some(credentials),
        credential_refresh,
        borrow_chatgpt: borrow_chatgpt && login_from.is_some(),
        copy_setup: copy_setup && login_from.is_some(),
        login_from,
        credential_check,
        fork_from,
    };
    let Issued {
        machine_id,
        credential,
        expires_ms,
    } = issued;
    drop(credential);
    match workspace.start(request).await {
        Ok(start) => Ok(RunnerStart {
            machine_id,
            expires_ms,
            start,
        }),
        Err(error) => {
            revoke_quietly(db, machines, &caller.org_id, &machine_id).await;
            Err(workspace_failure(error))
        }
    }
}

/// A woken sandbox runner: its machine, when its new credential expires and the DO's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerWake {
    pub machine_id: String,
    pub expires_ms: u64,
    /// The DO's `WakeResponse`, as JSON: `{state, restored, wakeMs}`.
    pub wake: Value,
}

impl RunnerWake {
    /// The API answer. It holds no credential.
    pub fn to_json(&self) -> Value {
        json!({
            "machine_id": self.machine_id,
            "credential_expires_ms": self.expires_ms,
            "state": self.wake.get("state"),
            "restored": self.wake.get("restored"),
            "wake_ms": self.wake.get("wakeMs"),
        })
    }
}

/// Wakes a sleeping `workspace_id` (M0-011): mints a new credential as a start does, but the
/// Machine DO keeps the runner's resume token, so the runner restored from the sleep backup
/// resumes its tunnel where it stopped. If the wake fails, the new credential is revoked and the
/// workspace stays asleep. Admin only.
pub async fn wake_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerWake, ApiError> {
    wake_runner_with(
        db,
        machines,
        workspace,
        caller,
        workspace_id,
        None,
        now_ms,
        request_id,
    )
    .await
}

/// [`wake_runner`] with the master keys and the GitHub App ([`Sources`]), for the credentials
/// bound to the workspace: the wake gives the outbound handler the workspace's credentials again
/// (M4-004, M6-001b), since the DO never keeps them.
#[allow(clippy::too_many_arguments)]
pub async fn wake_runner_with<'s>(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    keys: impl Into<Sources<'s>>,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerWake, ApiError> {
    check_admin(caller, workspace_id)?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_wake",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id }),
        ),
    )
    .await?;
    // Ask first: a wake of a running workspace would replace (and then revoke) the credential
    // its runner is using.
    if !workspace.asleep().await.map_err(workspace_failure)? {
        return Err(ApiError::new(
            409,
            "invalid_state",
            "workspace is not asleep; start it instead",
        ));
    }
    wake_asleep(
        db,
        machines,
        workspace,
        caller,
        workspace_id,
        keys.into(),
        now_ms,
    )
    .await
}

/// What a wake is told of the sign-in the workspace was given (`login_from`, Dec 29).
#[derive(Debug, Default)]
struct WakeLoginOf {
    from: Option<String>,
    borrow: bool,
    lost: bool,
}

/// The sign-in a workspace was given at its start, for its wake to copy again if a lost
/// container took it (Dec 29). The same checks as a start's: the source is a cloud workspace of
/// the same org, not archived, and the same person's as this one. Otherwise the wake is told it
/// is lost, so the runner asks the person to sign in again instead of the agent failing.
async fn wake_login(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<WakeLoginOf, ApiError> {
    let rows = db
        .query(
            "SELECT login_from, borrows_chatgpt, owner_user_id FROM workspaces \
             WHERE id = ? AND org_id = ?",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(WakeLoginOf::default());
    };
    let Some(source) = row.get("login_from").and_then(Value::as_str) else {
        return Ok(WakeLoginOf::default());
    };
    let owner = row.get("owner_user_id").and_then(Value::as_str);
    let sources = db
        .query(
            "SELECT owner_user_id, status FROM workspaces WHERE id = ? AND org_id = ? \
             AND kind = 'cloud'",
            &[source.into(), org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let usable = sources.first().is_some_and(|s| {
        s.get("status").and_then(Value::as_str) != Some("archived")
            && owner.is_some()
            && s.get("owner_user_id").and_then(Value::as_str) == owner
    });
    if !usable {
        return Ok(WakeLoginOf {
            lost: true,
            ..WakeLoginOf::default()
        });
    }
    Ok(WakeLoginOf {
        from: Some(workspace_object(org_id, source)),
        borrow: crate::workspaces::login::flag(row.get("borrows_chatgpt")),
        lost: false,
    })
}

/// Dec 30: the sign-in a bare runner start (`POST /v1/workspaces/{id}/runner`) copies, as
/// `POST /v1/workspaces/{id}/start` does: the source's DO name and whether it lends its ChatGPT
/// session, for a workspace that was given one (`login_from`). Only its owner may start it then
/// (`403`), and only from a source that is still theirs and not archived (`409`), so a start never
/// runs an agent without the sign-in it was given. `(None, false)` for a workspace given none.
pub async fn start_login(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
) -> Result<(Option<String>, bool), ApiError> {
    let rows = db
        .query(
            "SELECT login_from, owner_user_id FROM workspaces WHERE id = ? AND org_id = ?",
            &[workspace_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok((None, false));
    };
    if row.get("login_from").and_then(Value::as_str).is_none() {
        return Ok((None, false));
    }
    if row.get("owner_user_id").and_then(Value::as_str) != Some(caller.user_id.as_str()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner may start it: it starts with that person's own sign-in",
        ));
    }
    let login = wake_login(db, &caller.org_id, workspace_id).await?;
    if login.lost {
        return Err(ApiError::new(
            409,
            "invalid_state",
            "the workspace this one copies its sign-in from is gone or no longer yours: sign in \
             again in a workspace of yours and copy it from there",
        ));
    }
    Ok((login.from, login.borrow))
}

/// The wake itself, once the workspace is known to be asleep: the workspace's credentials, a new
/// machine credential that keeps the resume token, then the DO's wake. A failed wake revokes the
/// new credential.
async fn wake_asleep(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    sources: Sources<'_>,
    now_ms: u64,
) -> Result<RunnerWake, ApiError> {
    let credentials =
        crate::credentials::resolve(db, sources, &caller.org_id, workspace_id, now_ms).await?;
    let repos = crate::workspaces::repos::env_value(db, &caller.org_id, workspace_id).await?;
    let issued = issue(db, machines, caller, workspace_id, now_ms, true).await?;
    let credential_refresh = refresh_grant(sources, &credentials, caller, workspace_id, &issued);
    let credential_check = repos.credential_check_off.then_some(false);
    let newest_checkpoint =
        crate::checkpoints::backup::newest(db, &caller.org_id, workspace_id).await;
    let login = wake_login(db, &caller.org_id, workspace_id).await?;
    let request = WakeRequest {
        mode: Some(StartMode::Runner),
        env: Some(with_repos(
            runner_env(&issued.machine_id, &issued.credential, workspace_id),
            repos,
            &credentials,
        )),
        credentials: (!credentials.is_empty()).then_some(credentials),
        credential_refresh,
        image: None,
        credential_check,
        newest_checkpoint,
        login_from: login.from,
        borrow_chatgpt: login.borrow,
        login_lost: login.lost,
    };
    let Issued {
        machine_id,
        credential,
        expires_ms,
    } = issued;
    drop(credential);
    // M4-001h: a workspace on an older image wakes on the org's default. If that fails, the
    // second try is on its old image, so a move never keeps a workspace from waking.
    let newer = crate::images::newer_default(db, &caller.org_id, workspace_id).await?;
    let first = WakeRequest {
        image: newer.as_ref().map(|(_, digest)| digest.clone()),
        ..request.clone()
    };
    // A failed wake leaves the workspace asleep with its backups (the DO stops the container
    // again), so one more try is safe (M0-011c); the second failure is recorded with its reason.
    let mut moved = newer.is_some();
    let mut answer = workspace.wake_json(first).await;
    if answer.is_err() {
        moved = false;
        answer = workspace.wake_json(request).await;
    }
    if let (true, Ok(_), Some((tag, _))) = (moved, &answer, &newer) {
        moved_image(db, caller, workspace_id, tag).await;
    }
    match answer {
        Ok(wake) => Ok(RunnerWake {
            machine_id,
            expires_ms,
            wake,
        }),
        Err(error) => {
            revoke_quietly(db, machines, &caller.org_id, &machine_id).await;
            // Best effort: the wake's own error is what the caller gets either way.
            let _ = audit::record(
                db,
                &Event::by(
                    caller,
                    "workspace.wake_failed",
                    "machine",
                    &machine_id,
                    "",
                    json!({
                        "workspace_id": workspace_id,
                        "code": error.code.as_str(),
                        "error": clip_reason(&error.message),
                        "attempts": 2,
                    }),
                ),
            )
            .await;
            Err(workspace_failure(error))
        }
    }
}

/// Records that a workspace now runs `tag` after a start or wake moved it (M4-001h), audited
/// `workspace.image_moved`. Best effort: the workspace runs either way.
pub(crate) async fn moved_image(db: &impl Db, caller: &Principal, workspace_id: &str, tag: &str) {
    let from = crate::images::workspace_image(db, &caller.org_id, workspace_id)
        .await
        .ok()
        .and_then(|image| image["version"]["tag"].as_str().map(str::to_owned));
    if crate::images::set_workspace_image(db, &caller.org_id, workspace_id, tag)
        .await
        .is_ok()
    {
        let _ = audit::record(
            db,
            &Event::by(
                caller,
                "workspace.image_moved",
                "workspace",
                workspace_id,
                "",
                json!({ "from": from, "to": tag }),
            ),
        )
        .await;
    }
}

/// A wake's failure as kept in the audit log: one line of at most 300 characters.
fn clip_reason(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default();
    match line.char_indices().nth(300) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// What a message for a sleeping machine did to its workspace (M1A-010b).
#[derive(Debug, Clone, PartialEq)]
pub enum MessageWake {
    /// It was asleep and is waking with a new credential.
    Woke(RunnerWake),
    /// Left as it is, and why: `not_asleep` (running, or already waking), `not_running` (a
    /// workspace someone stopped stays stopped until started), `no_workspace`, `owner_not_admin`.
    Left(&'static str),
}

impl MessageWake {
    /// The internal answer to the Machine DO. It holds no credential.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Woke(woken) => json!({ "woke": true, "wake": woken.to_json() }),
            Self::Left(reason) => json!({ "woke": false, "reason": reason }),
        }
    }
}

/// Wakes the sleeping workspace of sandbox machine `machine_id` because a command was queued for
/// it while its runner was away (M1A-010b), as `POST /v1/workspaces/{id}/runner/wake` would:
/// a new credential, the resume token kept, the workspace's credentials given again.
///
/// The Machine DO asks; no person does. So the wake acts for the workspace's owner, and only
/// while the owner may still start it (admin or owner of the org), and only for a cloud
/// workspace whose admission state is `running`: one stopped by hand, queued or archived is
/// left alone. It is audited as `workspace.runner_wake` with `trigger: "message"`, by the owner
/// with no device. A workspace that is awake, or already waking, is left as it is, so asking
/// twice wakes it once.
#[allow(clippy::too_many_arguments)]
pub async fn wake_for_message<'s>(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    keys: impl Into<Sources<'s>>,
    now_ms: u64,
    request_id: &str,
) -> Result<MessageWake, ApiError> {
    wake_for(
        super::keepalive::MESSAGE,
        db,
        machines,
        workspace,
        org_id,
        workspace_id,
        machine_id,
        keys,
        now_ms,
        request_id,
    )
    .await
}

/// [`wake_for_message`], for what `trigger` says: a message, or one its owner still types (M7-020).
#[allow(clippy::too_many_arguments)]
pub async fn wake_for<'s>(
    trigger: &str,
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    keys: impl Into<Sources<'s>>,
    now_ms: u64,
    request_id: &str,
) -> Result<MessageWake, ApiError> {
    if !valid_workspace_id(workspace_id) || machine_id != sandbox_machine_id(org_id, workspace_id) {
        return Err(ApiError::invalid_request(
            "machine is not the sandbox machine of that workspace",
        ));
    }
    let rows = db
        .query(
            "SELECT owner_user_id, run_state FROM workspaces \
             WHERE org_id = ? AND id = ? AND kind = 'cloud' AND status = 'active'",
            &[org_id.into(), workspace_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(MessageWake::Left("no_workspace"));
    };
    if row.get("run_state").and_then(Value::as_str) != Some("running") {
        return Ok(MessageWake::Left("not_running"));
    }
    let Some(owner) = row.get("owner_user_id").and_then(Value::as_str) else {
        return Ok(MessageWake::Left("owner_not_admin"));
    };
    let role = crate::db::queries::member_role(db, org_id, owner)
        .await
        .map_err(db_failure)?;
    let Some(role) = role.filter(|role| role.allows(Role::Admin)) else {
        return Ok(MessageWake::Left("owner_not_admin"));
    };
    if !workspace.asleep().await.map_err(workspace_failure)? {
        return Ok(MessageWake::Left("not_asleep"));
    }
    crate::audit::record_runner(
        db,
        &crate::machines::driver::MachineAudit {
            org_id,
            actor_user_id: Some(owner),
            machine_id,
            action: "workspace.runner_wake".to_owned(),
            thread_id: None,
            request_id,
            detail: json!({ "workspace_id": workspace_id, "trigger": trigger }),
        },
    )
    .await?;
    let actor = Principal {
        user_id: owner.to_owned(),
        device_id: String::new(),
        org_id: org_id.to_owned(),
        role,
        display_name: String::new(),
        session_id: None,
    };
    wake_asleep(
        db,
        machines,
        workspace,
        &actor,
        workspace_id,
        keys.into(),
        now_ms,
    )
    .await
    .map(MessageWake::Woke)
}

/// Stops `workspace_id` and revokes its sandbox machine's credential, so a copy of it is useless
/// even before it expires. Idempotent. Admin only.
pub async fn stop_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    check_admin(caller, workspace_id)?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_stop",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id }),
        ),
    )
    .await?;
    let stopped = workspace
        .stop(StopRequest {})
        .await
        .map_err(workspace_failure)?;
    if crate::machines::admin::find(db, &caller.org_id, &machine_id)
        .await?
        .is_some()
    {
        mark_revoked(db, &caller.org_id, &machine_id).await?;
        machines.revoke(&machine_id).await?;
    }
    Ok(json!({
        "machine_id": machine_id,
        "state": stopped.state,
        "was_running": stopped.was_running,
    }))
}

async fn mark_revoked(db: &impl Db, org_id: &str, machine_id: &str) -> Result<(), ApiError> {
    db.execute(
        &format!(
            "UPDATE machines SET revoked_at = {NOW}, presence = 'offline', presence_since = {NOW} \
             WHERE id = ? AND org_id = ? AND revoked_at IS NULL"
        ),
        &[machine_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}
