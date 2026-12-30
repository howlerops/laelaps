//! Rust side of the Workspace Durable Object (plan §4.2 and §4.3, M0-008b).
//!
//! The Workspace DO is TypeScript (`workers/workspace`, M0-008a). The hub never re-implements
//! it: it binds the `WORKSPACE` namespace and calls `POST /rpc/<method>` on the object named by
//! the workspace id. This module holds the pieces that do not depend on the Worker runtime:
//!
//! - the wire types, which round-trip the JSON of `workers/workspace/src/types.ts`;
//! - the [`WorkspaceControl`] trait, the surface the hub codes against;
//! - [`WorkspaceError`] and the decoding of `Result<T>` and HTTP statuses into it;
//! - [`fake::FakeWorkspace`], an in-memory implementation for native tests.
//!
//! The namespace binding (`binding`) and the dev-fixture route (`dev`) are wasm32 only.
//!
//! Every method takes one request object and returns `Result<T, WorkspaceError>`. The futures
//! carry no `Send` bound, so the trait works on the single-threaded Worker runtime and needs no
//! async runtime (plan §4.2).

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub mod credential;
pub mod fake;
pub mod keepalive;

/// The Worker-side call through the `WORKSPACE` namespace binding.
#[cfg(target_arch = "wasm32")]
pub mod binding;

/// The `DEV_FIXTURES=1` route that drives the Workspace DO from `curl` and the dev test.
#[cfg(target_arch = "wasm32")]
pub mod dev;
#[cfg(target_arch = "wasm32")]
pub mod routes;

/// The RPC methods, in `RPC_METHODS` order of `types.ts`. Each one is a `POST /rpc/<method>`.
pub const RPC_METHODS: [&str; 12] = [
    "start",
    "stop",
    "status",
    "snapshot",
    "restore",
    "backup",
    "restoreBackup",
    "deleteBackup",
    "exec",
    "preview",
    "touch",
    "wake",
];

/// Whether `method` is one of [`RPC_METHODS`] (the path segment of `POST /rpc/<method>`).
pub fn is_rpc_method(method: &str) -> bool {
    RPC_METHODS.contains(&method)
}

/// A workspace id as the DO name: 1 to 128 characters of `[A-Za-z0-9_.-]`, the same set the
/// Workspace Worker accepts in `/w/<workspaceId>/...`.
pub fn valid_workspace_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

// ---- wire types (workers/workspace/src/types.ts) ----------------------------------------------

/// `InstanceType`: the sandbox sizes the Workspace DO accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstanceType {
    #[serde(rename = "lite")]
    Lite,
    #[serde(rename = "basic")]
    Basic,
    #[serde(rename = "standard-1")]
    Standard1,
    #[serde(rename = "standard-2")]
    Standard2,
    #[serde(rename = "standard-3")]
    Standard3,
    #[serde(rename = "standard-4")]
    Standard4,
}

/// `WorkspaceState`: the two states of the machine `stopped -> running -> stopped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceState {
    Stopped,
    Running,
}

/// `ErrorCode`. The HTTP status of each code is in [`ErrorCode::http_status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArgument,
    InvalidState,
    NotFound,
    SandboxError,
    Internal,
}

impl ErrorCode {
    /// The wire string, as in `types.ts`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::InvalidState => "invalid_state",
            Self::NotFound => "not_found",
            Self::SandboxError => "sandbox_error",
            Self::Internal => "internal",
        }
    }

    /// The HTTP status the Workspace DO answers with for this code (`index.ts`, `STATUS`).
    pub fn http_status(self) -> u16 {
        match self {
            Self::InvalidArgument => 400,
            Self::NotFound => 404,
            Self::InvalidState => 409,
            Self::SandboxError => 502,
            Self::Internal => 500,
        }
    }

    /// The code the DO answers with for an HTTP status, for a body that does not say which.
    pub fn from_http_status(status: u16) -> Self {
        match status {
            400 => Self::InvalidArgument,
            404 => Self::NotFound,
            409 => Self::InvalidState,
            502 => Self::SandboxError,
            _ => Self::Internal,
        }
    }
}

/// `StartRequest`. `instance` defaults to `standard-2` on the DO side, `mode` to `runner`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    /// Pinned workspace image reference.
    pub image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<StartMode>,
    /// Environment for the container's processes (the runner's sign-in details, M1A-016). The
    /// DO passes it to the container and never stores, logs or returns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<SecretEnv>,
    /// Idle time before the workspace sleeps (DO default 10 minutes; 0 never sleeps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_after_ms: Option<u64>,
    /// The hostnames the workspace may reach (M4-002), stored by the DO with the workspace. The
    /// container starts with egress off either way; `None` keeps what the DO has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<Vec<String>>,
    /// Credentials the DO's outbound handler injects (M4-004). Like `env`, the DO never stores,
    /// logs or returns them; every start and wake sends them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Vec<CredentialRule>>,
    /// What lets the outbound handler ask for fresh GitHub App tokens before those in
    /// `credentials` expire (M6-001b). Like them, never stored, logged or returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_refresh: Option<crate::github::app::RefreshGrant>,
    /// The DO name of the workspace whose Claude login this one starts with (M4-008c,
    /// `workspaces::login`): the Workspace Worker copies its token file between the two
    /// containers. A name, never a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_from: Option<String>,
    /// With `login_from` (M4-009b): also borrow that workspace's ChatGPT session, for Codex,
    /// oh-my-pi and Teumi. The Workspace Worker gets the session's files from the source, made
    /// without its real refresh token, and sends the copy's refreshes to the source. A flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub borrow_chatgpt: bool,
    /// With `login_from` (M4-008d): also copy that workspace's settings files (Claude Code's,
    /// git's, Codex's, oh-my-pi's and Teumi's, by the runner's allowlist, never a credential).
    /// Best effort on the DO side: its answer's `setup` says whether they came. A flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy_setup: bool,
    /// M4-014f: `Some(false)` turns the outbound handler's credential check on pushes off for
    /// this start (its creator's choice); `None` keeps it on. Sent again at every start and wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_check: Option<bool>,
    /// The DO name of the workspace this one is a fork of (M4-013a, `workspaces::login`): the
    /// Workspace Worker copies its project files and kept tools folder into the new container
    /// before the runner goes on. A name, never a path or a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_from: Option<String>,
}

/// What a start with `forkFrom` did (M4-013a, `StartResponse.forked` in types.ts): how many of
/// the source's directories were restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forked {
    pub dirs: u64,
}

/// What a start with `copySetup` did (M4-008d, `SetupCopied` in types.ts): whether the settings
/// files came, and how many were installed and left out. Counts only, never a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupCopied {
    pub copied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<u64>,
}

/// What a workspace holds that a new one can copy or borrow (`loginStatus`, M4-008c and
/// M4-009b): the Claude setup token, and its own ChatGPT sign-in. Yes or no, nothing more, and
/// when the Workspace DO last looked (`checkedAt`, ms; M7-012c), if it knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoginKinds {
    pub claude: bool,
    pub chatgpt: bool,
    pub checked_at: Option<i64>,
}

/// `CredentialRule` (types.ts): one credential the outbound handler injects for HTTPS requests to
/// `host` whose path matches one of `paths`, as `header: format` with the value in `format`'s
/// placeholder. Exactly one of `value` (an org credential the hub decrypted) and `secret` (a
/// Secrets Store secret's name, read by the Workspace Worker). `expires_ms` (`expiresMs`) is set
/// on a GitHub App token (M6-001b): when it stops working, so the outbound handler refreshes it
/// first. Its `Debug` never shows `value`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRule {
    pub id: String,
    pub host: String,
    pub paths: Vec<String>,
    pub header: String,
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(rename = "expiresMs", default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<u64>,
}

impl fmt::Debug for CredentialRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialRule")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("paths", &self.paths)
            .field("header", &self.header)
            .field("format", &self.format)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("secret", &self.secret)
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

/// `StartMode`: what the container runs as its main process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMode {
    /// The image's CMD, `sm --host sandbox`.
    Runner,
    /// `sleep infinity`: no runner (the sandbox spikes).
    Idle,
}

/// An environment that holds secrets: serialised as a plain JSON object, but its values never
/// appear in `Debug` output (logs, panics, test failures).
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretEnv(pub BTreeMap<String, String>);

impl fmt::Debug for SecretEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|key| (key, "<redacted>")))
            .finish()
    }
}

/// `StartResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartResponse {
    pub state: WorkspaceState,
    pub image: String,
    pub instance: InstanceType,
    /// Only for a start with `copy_setup` (M4-008d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<SetupCopied>,
    /// Only for a start with `fork_from` (M4-013a).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked: Option<Forked>,
}

/// `StopRequest`: the empty object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StopRequest {}

/// `StopResponse`. `was_running` is false when the workspace was already stopped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopResponse {
    pub state: WorkspaceState,
    pub was_running: bool,
}

/// `StatusRequest`: the empty object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StatusRequest {}

/// `StatusResponse`. Absent values are `null`, not missing keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResponse {
    pub state: WorkspaceState,
    pub image: Option<String>,
    pub instance: Option<InstanceType>,
    pub started_at: Option<u64>,
    pub last_snapshot_id: Option<String>,
    /// Stopped by sleep: `wake` brings it back with its data (plan §4.3).
    #[serde(default)]
    pub asleep: bool,
    #[serde(default)]
    pub slept_at: Option<u64>,
    /// When it sleeps if nothing happens before then.
    #[serde(default)]
    pub idle_at: Option<u64>,
    /// The last sleep and wake steps, oldest first: `{event, at, dir?, ms?, error?}` with
    /// `event` one of `backup`, `stop`, `sleep_failed`, `wake_start`, `wake_restore`,
    /// `wake_ready`. Kept as JSON: the hub only passes them on.
    #[serde(default)]
    pub sleep_log: Vec<serde_json::Value>,
}

/// `TouchRequest`: the empty object. Keeps a running workspace awake.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TouchRequest {}

/// `TouchResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchResponse {
    pub state: WorkspaceState,
    pub idle_at: Option<u64>,
}

/// `WakeRequest`: starts a sleeping workspace's image again with `env` and restores its sleep
/// backups before the runner reads its state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WakeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<StartMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<SecretEnv>,
    /// As for start: the credentials to inject, never stored by the DO.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Vec<CredentialRule>>,
    /// As for start (M6-001b).
    #[serde(
        rename = "credentialRefresh",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub credential_refresh: Option<crate::github::app::RefreshGrant>,
    /// M4-001h: wake on this image (the org's newer default, by digest) instead of the one it
    /// slept on; the DO keeps it once the wake works. `None` wakes on the old one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// As for start (M4-014f).
    #[serde(
        rename = "credentialCheck",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub credential_check: Option<bool>,
    /// Dec 29: the workspace's newest checkpoint of /workspace. Used only when the container had
    /// stopped on its own and the checkpoint is newer than the last sleep: the wake restores it in
    /// place of the sleep's /workspace, so the files come back as the last turn left them.
    #[serde(
        rename = "newestCheckpoint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub newest_checkpoint: Option<NewestCheckpoint>,
    /// Dec 29: the DO name of the workspace whose sign-in this one was given (`login_from`),
    /// checked here as at a start: the wake copies it again only if a lost container took it.
    #[serde(rename = "loginFrom", default, skip_serializing_if = "Option::is_none")]
    pub login_from: Option<String>,
    /// With `login_from`: the sign-in is the source's borrowed ChatGPT session (M4-009b).
    #[serde(
        rename = "borrowChatgpt",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub borrow_chatgpt: bool,
    /// Dec 29: the workspace was given a sign-in whose source is gone (archived, or no longer
    /// its owner's): a missing one cannot come back, and the runner is told so.
    #[serde(
        rename = "loginLost",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub login_lost: bool,
}

/// What a wake did with a workspace's copied sign-in (Dec 29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WakeLogin {
    Kept,
    Copied,
    Missing,
}

/// A checkpoint's backup and when it was made (RFC 3339, as D1 keeps it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewestCheckpoint {
    pub handle: BackupHandle,
    pub at: String,
}

/// `WakeResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeResponse {
    pub state: WorkspaceState,
    pub restored: u32,
    pub wake_ms: u64,
    /// Dec 29: what became of the workspace's copied sign-in; `None` for one given none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<WakeLogin>,
}

/// `SnapshotRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `SnapshotResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotResponse {
    pub id: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `RestoreRequest`: restarts the container from a snapshot id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreRequest {
    pub id: String,
}

/// `RestoreResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResponse {
    pub state: WorkspaceState,
    pub restored_from: String,
}

/// `BackupHandle`: an opaque record of one DirectoryBackup, passed back to `restoreBackup`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupHandle {
    pub id: String,
    pub dir: String,
    pub size: u64,
    pub sha256: String,
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `BackupRequest`: `dir` is an absolute directory inside the sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupRequest {
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `BackupResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupResponse {
    pub handle: BackupHandle,
}

/// `RestoreBackupRequest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreBackupRequest {
    pub handle: BackupHandle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

/// `RestoreBackupResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreBackupResponse {
    pub restored: bool,
    pub dir: String,
}

/// `DeleteBackupRequest`: deletes the backup's object in R2 (M1A-012 prunes old checkpoints).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeleteBackupRequest {
    pub handle: BackupHandle,
}

/// `DeleteBackupResponse`: `{deleted: true, id}`. Deleting twice is fine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeleteBackupResponse {
    pub deleted: bool,
    pub id: String,
}

/// `ForgetRequest` (Dec 30): the workspace is deleted. `also` are the hub's checkpoint backups of
/// it, deleted with its own sleep backups. At most [`FORGET_BATCH`] a call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ForgetRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<BackupHandle>,
}

/// The most backups one `forget` call takes in `also`.
pub const FORGET_BATCH: usize = 200;

/// `ForgetResponse`: the backups deleted now, and those that wait (lent to a copy a moment ago,
/// or a delete that failed, which the DO tries again on its own).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetResponse {
    pub deleted: u32,
    pub waiting: u32,
}

/// `ExecRequest`: `cmd` is argv, not a shell line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub cmd: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// `ExecResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResponse {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `PreviewRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PreviewRequest {
    pub port: u16,
}

/// `PreviewResponse`. `path` is on the DO's fetch handler, not a URL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewResponse {
    pub port: u16,
    pub path: String,
}

// ---- errors and the Result envelope ------------------------------------------------------------

/// A failed Workspace call: the `RpcError` of the DO, or a transport failure mapped to
/// `internal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceError {
    pub code: ErrorCode,
    pub message: String,
}

impl WorkspaceError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for WorkspaceError {}

/// The `Result<T>` envelope of `types.ts`: `{ok:true,value}` or `{ok:false,error}`.
#[derive(Deserialize)]
struct Envelope<T> {
    ok: bool,
    value: Option<T>,
    error: Option<RpcError>,
}

/// The `RpcError` body: `{code, message}`.
#[derive(Deserialize)]
struct RpcError {
    code: ErrorCode,
    message: String,
}

/// Longest part of an unexpected body that goes into an error message.
const MAX_BODY_IN_MESSAGE: usize = 200;

/// Decodes one `POST /rpc/<method>` answer.
///
/// An `{ok:false,error}` body wins: its code is the answer. Any other body (not JSON, or not the
/// envelope) becomes an error whose code follows the HTTP status (`400` invalid_argument, `404`
/// not_found, `409` invalid_state, `502` sandbox_error, anything else internal).
pub fn decode_response<T: DeserializeOwned>(status: u16, body: &str) -> Result<T, WorkspaceError> {
    match serde_json::from_str::<Envelope<T>>(body) {
        Ok(Envelope {
            ok: true,
            value: Some(value),
            ..
        }) if (200..300).contains(&status) => Ok(value),
        Ok(Envelope {
            ok: false,
            error: Some(error),
            ..
        }) => Err(WorkspaceError::new(error.code, error.message)),
        _ => Err(error_from_status(status, body)),
    }
}

/// The error for an answer that is not a `Result` envelope.
pub fn error_from_status(status: u16, body: &str) -> WorkspaceError {
    let snippet: String = body.chars().take(MAX_BODY_IN_MESSAGE).collect();
    WorkspaceError::new(
        ErrorCode::from_http_status(status),
        format!("workspace DO answered HTTP {status}: {snippet}"),
    )
}

// ---- the trait ----------------------------------------------------------------------------------

/// The hub's view of one Workspace DO. The `WORKSPACE` binding implements it on wasm32 by calling
/// the object; [`fake::FakeWorkspace`] implements it in memory for native tests.
///
/// The methods return `impl Future` without a `Send` bound: the Worker runtime is
/// single-threaded, and the native fake is driven by any single-threaded executor.
pub trait WorkspaceControl {
    fn start(
        &self,
        req: StartRequest,
    ) -> impl Future<Output = Result<StartResponse, WorkspaceError>>;
    fn stop(&self, req: StopRequest) -> impl Future<Output = Result<StopResponse, WorkspaceError>>;
    fn status(
        &self,
        req: StatusRequest,
    ) -> impl Future<Output = Result<StatusResponse, WorkspaceError>>;
    fn snapshot(
        &self,
        req: SnapshotRequest,
    ) -> impl Future<Output = Result<SnapshotResponse, WorkspaceError>>;
    fn restore(
        &self,
        req: RestoreRequest,
    ) -> impl Future<Output = Result<RestoreResponse, WorkspaceError>>;
    fn backup(
        &self,
        req: BackupRequest,
    ) -> impl Future<Output = Result<BackupResponse, WorkspaceError>>;
    fn restore_backup(
        &self,
        req: RestoreBackupRequest,
    ) -> impl Future<Output = Result<RestoreBackupResponse, WorkspaceError>>;
    fn exec(&self, req: ExecRequest) -> impl Future<Output = Result<ExecResponse, WorkspaceError>>;

    /// `deleteBackup`: removes a backup's object (M1A-012). The container need not run. A
    /// control that does not implement it refuses with `internal`.
    fn delete_backup(
        &self,
        req: DeleteBackupRequest,
    ) -> impl Future<Output = Result<DeleteBackupResponse, WorkspaceError>> {
        let _ = req;
        async {
            Err(WorkspaceError::new(
                ErrorCode::Internal,
                "this workspace control cannot delete backups",
            ))
        }
    }

    /// `forget` (Dec 30): the workspace is deleted, with its backups. A control that does not
    /// implement it refuses with `internal`, so the workspace is not archived with them left.
    fn forget(
        &self,
        req: ForgetRequest,
    ) -> impl Future<Output = Result<ForgetResponse, WorkspaceError>> {
        let _ = req;
        async {
            Err(WorkspaceError::new(
                ErrorCode::Internal,
                "this workspace control cannot delete a workspace's backups",
            ))
        }
    }

    fn preview(
        &self,
        req: PreviewRequest,
    ) -> impl Future<Output = Result<PreviewResponse, WorkspaceError>>;
    fn touch(
        &self,
        req: TouchRequest,
    ) -> impl Future<Output = Result<TouchResponse, WorkspaceError>>;
    fn wake(&self, req: WakeRequest) -> impl Future<Output = Result<WakeResponse, WorkspaceError>>;

    /// Whether the workspace is asleep. The binding reads that one field, so the Worker carries
    /// no `StatusResponse` decoder for it (the hub's bundle has a size limit).
    fn asleep(&self) -> impl Future<Output = Result<bool, WorkspaceError>> {
        async { Ok(self.status(StatusRequest {}).await?.asleep) }
    }

    /// Whether it was started and not stopped since: it runs, or it sleeps.
    fn there(&self) -> impl Future<Output = Result<bool, WorkspaceError>> {
        async {
            let status = self.status(StatusRequest {}).await?;
            Ok(status.asleep || status.state == WorkspaceState::Running)
        }
    }

    /// `loginStatus` (M4-008c): whether the workspace holds a Claude login a new workspace can
    /// copy. Only that yes or no. A control that does not implement it refuses.
    fn login_present(&self) -> impl Future<Output = Result<bool, WorkspaceError>> {
        async {
            Err(WorkspaceError::new(
                ErrorCode::Internal,
                "this workspace control cannot read a login status",
            ))
        }
    }

    /// `loginStatus` with the ChatGPT sign-in too (M4-009b). By default, [`Self::login_present`]
    /// and no ChatGPT sign-in.
    fn logins(&self) -> impl Future<Output = Result<LoginKinds, WorkspaceError>> {
        async {
            Ok(LoginKinds {
                claude: self.login_present().await?,
                chatgpt: false,
                checked_at: None,
            })
        }
    }

    /// [`WorkspaceControl::wake`] with the answer kept as JSON, which the hub only passes on.
    fn wake_json(
        &self,
        req: WakeRequest,
    ) -> impl Future<Output = Result<serde_json::Value, WorkspaceError>> {
        async {
            let woken = self.wake(req).await?;
            serde_json::to_value(woken)
                .map_err(|e| WorkspaceError::new(ErrorCode::Internal, e.to_string()))
        }
    }
}
