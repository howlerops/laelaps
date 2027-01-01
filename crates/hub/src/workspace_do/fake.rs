//! In-memory [`WorkspaceControl`] for native tests (M0-008b).
//!
//! It mirrors `workers/workspace/src/core.ts` over `fake.ts` (`FakeSandbox`): the same
//! `stopped -> running -> stopped` machine, the same argument checks, and the same error code and
//! message for each invalid state (`409 invalid_state`, `404 not_found`, `400 invalid_argument`).
//! The sandbox is fake, so `exec` only knows `echo`, `false` and `env`, as `FakeSandbox` does, and a
//! shell script does nothing and ends well.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::{
    BackupHandle, BackupRequest, BackupResponse, DeleteBackupRequest, DeleteBackupResponse,
    ErrorCode, ExecRequest, ExecResponse, ForgetRequest, ForgetResponse, InstanceType,
    PreviewRequest, PreviewResponse, RestoreBackupRequest, RestoreBackupResponse, RestoreRequest,
    RestoreResponse, SnapshotRequest, SnapshotResponse, StartRequest, StartResponse, StatusRequest,
    StatusResponse, StopRequest, StopResponse, TouchRequest, TouchResponse, WakeLogin, WakeRequest,
    WakeResponse, WorkspaceControl, WorkspaceError, WorkspaceState,
};

/// The instance size used when a request does not name one (`DEFAULT_INSTANCE` in `core.ts`).
pub const DEFAULT_INSTANCE: InstanceType = InstanceType::Standard2;

/// The clock of the fake: the first start is at this many milliseconds, then 1 s per start.
const FAKE_EPOCH_MS: u64 = 1_700_000_000_000;

/// The size the fake reports for a snapshot (`FakeSandbox.snapshot`).
const SNAPSHOT_SIZE: u64 = 1024;

#[derive(Debug, Default)]
struct State {
    running: bool,
    image: Option<String>,
    instance: Option<InstanceType>,
    started_at: Option<u64>,
    last_snapshot_id: Option<String>,
    seq: u64,
    snapshots: BTreeSet<String>,
    backups: BTreeSet<String>,
    /// The backups deleted (`deleteBackup`), in order.
    deleted: Vec<String>,
    /// The backups restored (`restoreBackup`), in order.
    restored: Vec<String>,
    /// Every `exec` argv, in order.
    execs: Vec<Vec<String>>,
    /// The `env` of the last start: what the container's processes saw.
    env: Option<BTreeMap<String, String>>,
    starts: u64,
    asleep: bool,
    touches: u64,
    /// The `sleep_after_ms` of the last start.
    sleep_after_ms: Option<u64>,
    /// The egress allowlist the DO keeps (M4-002); a start without one keeps it.
    egress: Option<Vec<String>>,
    /// The credential rules of the last start or wake (the outbound handler's props, M4-004).
    credentials: Option<Vec<super::CredentialRule>>,
    /// The sign-ins it says it holds (`loginStatus`); `None` refuses, as a control without it does.
    logins: Option<super::LoginKinds>,
    /// It takes a while to say so once: others get their turn meanwhile.
    slow: bool,
    /// The sign-in it is to copy cannot be read, so it does not start.
    no_login: bool,
    /// The workspace whose sign-in the last start copied.
    login_from: Option<String>,
    /// The `fork_from` of the last start (M4-013a).
    fork_from: Option<String>,
    /// What the last wake was told of the workspace's sign-in: its source, and whether it borrows.
    woke_login: Option<(Option<String>, bool, bool)>,
    /// Whether the sign-in is missing in the container: a wake then copies it again.
    lost_login: bool,
    /// Dec 30: `forget` calls, each with the ids of its `also`.
    forgets: Vec<Vec<String>>,
    /// The next `forget` fails.
    fail_forget: bool,
}

/// One in-memory workspace. Methods take `&self` (interior mutability), as the trait requires. A
/// clone is another handle to the same one.
#[derive(Debug, Clone, Default)]
pub struct FakeWorkspace {
    state: Rc<RefCell<State>>,
}

impl FakeWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    /// The fake's own clock: 1 s later per start or restore, starting at [`FAKE_EPOCH_MS`].
    fn tick(state: &mut State) -> u64 {
        state.seq += 1;
        FAKE_EPOCH_MS + state.seq * 1_000
    }

    /// The `env` the last start passed to the container (`None`: none was given).
    pub fn started_env(&self) -> Option<BTreeMap<String, String>> {
        self.state.borrow().env.clone()
    }

    /// The credential rules the last start or wake gave the outbound handler.
    pub fn started_credentials(&self) -> Option<Vec<super::CredentialRule>> {
        self.state.borrow().credentials.clone()
    }

    /// Signs in there, as a person does in its terminal.
    pub fn sign_in(&self, logins: super::LoginKinds) {
        self.state.borrow_mut().logins = Some(logins);
    }

    /// Takes a while the next time it is asked for its sign-ins.
    pub fn be_slow(&self) {
        self.state.borrow_mut().slow = true;
    }

    /// Whether a start finds no sign-in to copy where it looks for one.
    pub fn find_no_login(&self, none: bool) {
        self.state.borrow_mut().no_login = none;
    }

    /// The workspace whose sign-in the last start copied.
    pub fn login_from(&self) -> Option<String> {
        self.state.borrow().login_from.clone()
    }

    /// What the last wake was told of the sign-in: `(login_from, borrow_chatgpt, login_lost)`.
    pub fn woke_login(&self) -> Option<(Option<String>, bool, bool)> {
        self.state.borrow().woke_login.clone()
    }

    /// The container lost its sign-in (a lost container comes back with /workspace only).
    pub fn lose_login(&self) {
        self.state.borrow_mut().lost_login = true;
    }

    /// The DO name the last start forked from (M4-013a; `None`: not a fork).
    pub fn started_fork_from(&self) -> Option<String> {
        self.state.borrow().fork_from.clone()
    }

    /// How many times the workspace was started.
    pub fn starts(&self) -> u64 {
        self.state.borrow().starts
    }

    /// Puts a running workspace to sleep, as the DO's idle alarm does (tests).
    pub fn sleep(&self) {
        let mut state = self.state.borrow_mut();
        if state.running {
            state.running = false;
            state.started_at = None;
            state.asleep = true;
        }
    }

    /// When it says it was started or woken last (tests with a clock of their own).
    pub fn say_started(&self, at_ms: u64) {
        self.state.borrow_mut().started_at = Some(at_ms);
    }

    /// The `sleep_after_ms` the last start asked for.
    pub fn sleep_after_ms(&self) -> Option<u64> {
        self.state.borrow().sleep_after_ms
    }

    /// The egress allowlist the workspace keeps (`None`: never given).
    pub fn egress(&self) -> Option<Vec<String>> {
        self.state.borrow().egress.clone()
    }

    /// The instance of the running workspace (`None`: stopped).
    pub fn instance(&self) -> Option<InstanceType> {
        self.state.borrow().instance
    }

    /// Whether the workspace is asleep.
    pub fn asleep(&self) -> bool {
        self.state.borrow().asleep
    }

    /// The backup ids that exist (made and not deleted).
    pub fn backups(&self) -> Vec<String> {
        self.state.borrow().backups.iter().cloned().collect()
    }

    /// The backup ids `deleteBackup` removed, in order.
    pub fn deleted_backups(&self) -> Vec<String> {
        self.state.borrow().deleted.clone()
    }

    /// The `forget` calls (Dec 30), each with the ids of the checkpoints it was given.
    pub fn forgets(&self) -> Vec<Vec<String>> {
        self.state.borrow().forgets.clone()
    }

    /// The next `forget` fails, as one the DO cannot finish does.
    pub fn fail_next_forget(&self) {
        self.state.borrow_mut().fail_forget = true;
    }

    /// The backup ids `restoreBackup` restored, in order.
    pub fn restored_backups(&self) -> Vec<String> {
        self.state.borrow().restored.clone()
    }

    /// Every `exec` argv the workspace ran, in order.
    pub fn execs(&self) -> Vec<Vec<String>> {
        self.state.borrow().execs.clone()
    }

    /// How many `touch` calls reached a running workspace.
    pub fn touches(&self) -> u64 {
        self.state.borrow().touches
    }

    fn require_running(state: &State) -> Result<(), WorkspaceError> {
        if state.running {
            Ok(())
        } else {
            Err(invalid_state("workspace is stopped; call start first"))
        }
    }
}

fn fail(code: ErrorCode, message: impl Into<String>) -> WorkspaceError {
    WorkspaceError::new(code, message)
}

fn invalid_argument(message: impl Into<String>) -> WorkspaceError {
    fail(ErrorCode::InvalidArgument, message)
}

fn invalid_state(message: impl Into<String>) -> WorkspaceError {
    fail(ErrorCode::InvalidState, message)
}

fn not_found(message: impl Into<String>) -> WorkspaceError {
    fail(ErrorCode::NotFound, message)
}

/// A non-empty string of at most `max` characters with no NUL (`str` in `core.ts`).
fn check_str(value: &str, what: &str, max: usize) -> Result<(), WorkspaceError> {
    if value.is_empty() {
        return Err(invalid_argument(format!(
            "{what} must be a non-empty string"
        )));
    }
    if value.chars().count() > max {
        return Err(invalid_argument(format!(
            "{what} is longer than {max} characters"
        )));
    }
    if value.contains('\0') {
        return Err(invalid_argument(format!("{what} must not contain NUL")));
    }
    Ok(())
}

/// An absolute path with no `..` segment (`absDir` in `core.ts`).
fn check_abs_dir(value: &str, what: &str) -> Result<(), WorkspaceError> {
    check_str(value, what, 4096)?;
    if !value.starts_with('/') {
        return Err(invalid_argument(format!("{what} must be an absolute path")));
    }
    if value.split('/').any(|segment| segment == "..") {
        return Err(invalid_argument(format!("{what} must not contain ..")));
    }
    Ok(())
}

/// An env key as `core.ts` accepts it: `[A-Za-z_][A-Za-z0-9_]*`.
fn check_env_key(key: &str) -> Result<(), WorkspaceError> {
    let mut chars = key.chars();
    let first_ok = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_');
    if first_ok && chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Ok(())
    } else {
        Err(invalid_argument(format!("env key {key:?} is invalid")))
    }
}

/// The fake's answer for an argv (`FakeSandbox.exec`).
fn fake_exec(cmd: &[String], env: Option<&BTreeMap<String, String>>) -> ExecResponse {
    let (bin, args) = match cmd.split_first() {
        Some(parts) => parts,
        None => {
            return ExecResponse {
                exit_code: 127,
                stdout: String::new(),
                stderr: "empty command\n".to_owned(),
            };
        }
    };
    match bin.as_str() {
        "echo" => ExecResponse {
            exit_code: 0,
            stdout: format!("{}\n", args.join(" ")),
            stderr: String::new(),
        },
        "false" => ExecResponse {
            exit_code: 1,
            stdout: String::new(),
            stderr: String::new(),
        },
        "env" => ExecResponse {
            exit_code: 0,
            stdout: env
                .map(|vars| vars.iter().map(|(k, v)| format!("{k}={v}\n")).collect())
                .unwrap_or_default(),
            stderr: String::new(),
        },
        "sh" => ExecResponse {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        },
        other => ExecResponse {
            exit_code: 127,
            stdout: String::new(),
            stderr: format!("{other}: command not found\n"),
        },
    }
}

impl WorkspaceControl for FakeWorkspace {
    async fn start(&self, req: StartRequest) -> Result<StartResponse, WorkspaceError> {
        check_str(&req.image, "image", 512)?;
        if let Some(env) = &req.env {
            for key in env.0.keys() {
                check_env_key(key)?;
            }
        }
        let instance = req.instance.unwrap_or(DEFAULT_INSTANCE);
        let mut state = self.state.borrow_mut();
        if state.running {
            return Err(invalid_state("workspace is already running"));
        }
        if state.asleep {
            return Err(invalid_state(
                "workspace is asleep; call wake, or stop to forget the sleep",
            ));
        }
        if state.no_login && req.login_from.is_some() {
            return Err(invalid_state("the source has no Claude token to copy"));
        }
        state.env = req.env.map(|env| env.0);
        state.credentials = req.credentials;
        state.sleep_after_ms = req.sleep_after_ms;
        state.login_from = req.login_from.clone();
        if req.egress.is_some() {
            state.egress = req.egress.clone();
        }
        state.starts += 1;
        state.running = true;
        state.image = Some(req.image.clone());
        state.instance = Some(instance);
        let now = Self::tick(&mut state);
        state.started_at = Some(now);
        // M4-008d: the Workspace Worker installs the source's settings with the login; the fake
        // says it did, with no files.
        let setup = (req.copy_setup && req.login_from.is_some()).then_some(
            crate::workspace_do::SetupCopied {
                copied: true,
                files: Some(0),
                skipped: Some(0),
            },
        );
        // M4-013a: the Workspace Worker restores the source's project files and kept tools.
        let forked = req
            .fork_from
            .is_some()
            .then_some(crate::workspace_do::Forked { dirs: 2 });
        state.fork_from.clone_from(&req.fork_from);
        Ok(StartResponse {
            state: WorkspaceState::Running,
            image: req.image,
            instance,
            setup,
            forked,
        })
    }

    async fn stop(&self, _req: StopRequest) -> Result<StopResponse, WorkspaceError> {
        let mut state = self.state.borrow_mut();
        let was_running = state.running;
        state.running = false;
        state.started_at = None;
        state.asleep = false;
        Ok(StopResponse {
            state: WorkspaceState::Stopped,
            was_running,
        })
    }

    async fn status(&self, _req: StatusRequest) -> Result<StatusResponse, WorkspaceError> {
        let state = self.state.borrow();
        Ok(StatusResponse {
            state: if state.running {
                WorkspaceState::Running
            } else {
                WorkspaceState::Stopped
            },
            image: state.image.clone(),
            instance: state.instance,
            // Only a running workspace has a start time (`status` in core.ts).
            started_at: if state.running {
                state.started_at
            } else {
                None
            },
            last_snapshot_id: state.last_snapshot_id.clone(),
            asleep: state.asleep,
            slept_at: None,
            idle_at: None,
            sleep_log: Vec::new(),
        })
    }

    async fn snapshot(&self, req: SnapshotRequest) -> Result<SnapshotResponse, WorkspaceError> {
        if let Some(name) = &req.name {
            check_str(name, "name", 256)?;
        }
        let mut state = self.state.borrow_mut();
        Self::require_running(&state)?;
        state.seq += 1;
        let id = format!("snap-{}", state.seq);
        state.snapshots.insert(id.clone());
        state.last_snapshot_id = Some(id.clone());
        Ok(SnapshotResponse {
            id,
            size: SNAPSHOT_SIZE,
            name: req.name,
        })
    }

    async fn restore(&self, req: RestoreRequest) -> Result<RestoreResponse, WorkspaceError> {
        check_str(&req.id, "id", 128)?;
        let mut state = self.state.borrow_mut();
        if !state.snapshots.contains(&req.id) {
            return Err(not_found(format!("unknown snapshot {}", req.id)));
        }
        state.running = true;
        if state.instance.is_none() {
            state.instance = Some(DEFAULT_INSTANCE);
        }
        let now = Self::tick(&mut state);
        state.started_at = Some(now);
        Ok(RestoreResponse {
            state: WorkspaceState::Running,
            restored_from: req.id,
        })
    }

    async fn backup(&self, req: BackupRequest) -> Result<BackupResponse, WorkspaceError> {
        check_abs_dir(&req.dir, "dir")?;
        if let Some(name) = &req.name {
            check_str(name, "name", 256)?;
        }
        let mut state = self.state.borrow_mut();
        Self::require_running(&state)?;
        state.seq += 1;
        let id = format!("bak-{}", state.seq);
        state.backups.insert(id.clone());
        Ok(BackupResponse {
            handle: BackupHandle {
                id,
                dir: req.dir,
                size: 2048,
                sha256: "0".repeat(64),
                format: "tar+zstd/1".to_owned(),
                name: req.name,
            },
        })
    }

    async fn restore_backup(
        &self,
        req: RestoreBackupRequest,
    ) -> Result<RestoreBackupResponse, WorkspaceError> {
        let handle = &req.handle;
        check_str(&handle.id, "handle.id", 128)?;
        check_abs_dir(&handle.dir, "handle.dir")?;
        check_str(&handle.sha256, "handle.sha256", 128)?;
        check_str(&handle.format, "handle.format", 64)?;
        if let Some(name) = &handle.name {
            check_str(name, "handle.name", 256)?;
        }
        if let Some(dir) = &req.dir {
            check_abs_dir(dir, "dir")?;
        }
        let mut state = self.state.borrow_mut();
        Self::require_running(&state)?;
        if !state.backups.contains(&handle.id) {
            return Err(not_found(format!("unknown backup {}", handle.id)));
        }
        state.restored.push(handle.id.clone());
        Ok(RestoreBackupResponse {
            restored: true,
            dir: req.dir.unwrap_or_else(|| handle.dir.clone()),
        })
    }

    async fn exec(&self, req: ExecRequest) -> Result<ExecResponse, WorkspaceError> {
        if req.cmd.is_empty() || req.cmd.len() > 256 {
            return Err(invalid_argument(
                "cmd must be a non-empty array of at most 256 strings",
            ));
        }
        for (i, arg) in req.cmd.iter().enumerate() {
            check_str(arg, &format!("cmd[{i}]"), 65536)?;
        }
        if let Some(env) = &req.env {
            for (key, value) in env {
                check_env_key(key)?;
                if value.contains('\0') {
                    return Err(invalid_argument(format!(
                        "env value for {key} must be a string"
                    )));
                }
            }
        }
        if let Some(cwd) = &req.cwd {
            check_abs_dir(cwd, "cwd")?;
        }
        let mut state = self.state.borrow_mut();
        Self::require_running(&state)?;
        state.execs.push(req.cmd.clone());
        Ok(fake_exec(&req.cmd, req.env.as_ref()))
    }

    async fn delete_backup(
        &self,
        req: DeleteBackupRequest,
    ) -> Result<DeleteBackupResponse, WorkspaceError> {
        let handle = &req.handle;
        check_str(&handle.id, "handle.id", 128)?;
        check_abs_dir(&handle.dir, "handle.dir")?;
        // Like the DO: no running container needed, and deleting twice is fine.
        let mut state = self.state.borrow_mut();
        state.backups.remove(&handle.id);
        state.deleted.push(handle.id.clone());
        Ok(DeleteBackupResponse {
            deleted: true,
            id: handle.id.clone(),
        })
    }

    async fn forget(&self, req: ForgetRequest) -> Result<ForgetResponse, WorkspaceError> {
        let mut state = self.state.borrow_mut();
        if std::mem::take(&mut state.fail_forget) {
            return Err(WorkspaceError::new(
                ErrorCode::SandboxError,
                "the workspace could not be stopped",
            ));
        }
        if req.also.len() > super::FORGET_BATCH {
            return Err(invalid_argument(
                "also must be a list of at most 200 backups",
            ));
        }
        state.running = false;
        state.started_at = None;
        state.asleep = false;
        let ids: Vec<String> = req.also.iter().map(|h| h.id.clone()).collect();
        for id in &ids {
            state.backups.remove(id);
            state.deleted.push(id.clone());
        }
        state.forgets.push(ids.clone());
        Ok(ForgetResponse {
            deleted: ids.len() as u32,
            waiting: 0,
        })
    }

    async fn preview(&self, req: PreviewRequest) -> Result<PreviewResponse, WorkspaceError> {
        if req.port == 0 {
            return Err(invalid_argument("port must be an integer in 1..65535"));
        }
        let state = self.state.borrow();
        Self::require_running(&state)?;
        Ok(PreviewResponse {
            port: req.port,
            path: format!("/preview/{}/", req.port),
        })
    }

    async fn login_present(&self) -> Result<bool, WorkspaceError> {
        Ok(self.logins().await?.claude)
    }

    async fn logins(&self) -> Result<super::LoginKinds, WorkspaceError> {
        std::future::poll_fn(
            |_| match std::mem::take(&mut self.state.borrow_mut().slow) {
                true => std::task::Poll::Pending,
                false => std::task::Poll::Ready(()),
            },
        )
        .await;
        self.state.borrow().logins.ok_or_else(|| {
            WorkspaceError::new(ErrorCode::Internal, "this fake was given no sign-ins")
        })
    }

    async fn touch(&self, _req: TouchRequest) -> Result<TouchResponse, WorkspaceError> {
        let mut state = self.state.borrow_mut();
        if !state.running {
            return Ok(TouchResponse {
                state: WorkspaceState::Stopped,
                idle_at: None,
            });
        }
        state.touches += 1;
        Ok(TouchResponse {
            state: WorkspaceState::Running,
            idle_at: None,
        })
    }

    async fn wake(&self, req: WakeRequest) -> Result<WakeResponse, WorkspaceError> {
        if let Some(env) = &req.env {
            for key in env.0.keys() {
                check_env_key(key)?;
            }
        }
        let mut state = self.state.borrow_mut();
        if state.running {
            return Err(invalid_state("workspace is already running"));
        }
        if !state.asleep {
            return Err(invalid_state("workspace is not asleep"));
        }
        state.env = req.env.map(|env| env.0);
        state.credentials = req.credentials;
        state.starts += 1;
        state.running = true;
        state.asleep = false;
        let now = Self::tick(&mut state);
        state.started_at = Some(now);
        let given = req.login_from.is_some() || req.login_lost;
        state.woke_login =
            given.then(|| (req.login_from.clone(), req.borrow_chatgpt, req.login_lost));
        // As the DO does: one that is there stays, a missing one is copied again from its source.
        let login = given.then(|| match (state.lost_login, req.login_from.is_some()) {
            (false, _) => WakeLogin::Kept,
            (true, true) => {
                state.lost_login = false;
                WakeLogin::Copied
            }
            (true, false) => WakeLogin::Missing,
        });
        Ok(WakeResponse {
            state: WorkspaceState::Running,
            restored: 2,
            wake_ms: 0,
            login,
        })
    }
}
