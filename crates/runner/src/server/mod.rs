//! `sm rc`: the runner's server mode (PLAN-v2-ade.md §4.10). The machine connects to the hub,
//! advertises the harnesses it found, and runs the agent sessions that phones and desktops
//! dispatch to it.
//!
//! - With a sign-in sink, the machine prints the hub's web address for the phone as a QR code and
//!   a URL, at start and on `SIGUSR1` ([`signin`]); the phone signs in there by email.
//! - One tunnel ([`crate::tunnel`]) for the machine; its sleep watcher runs beside it.
//! - One session per thread: its own [`sidecar::bridge::Bridge`] over its own harness process
//!   (`Bridge::spawn_with`, so a crashed agent is started again and resumed on the next prompt)
//!   and its own sidecar store under `<state dir>/sessions/<thread id>`. A shared store would let
//!   one bridge's start-up end the interrupts of another session.
//! - [`router`] reads the tunnel's commands and hands each to its session, or answers it itself
//!   with `command_result` (`capacity`, `harness_missing`, `unknown_thread`, `invalid`).
//! - `--spawn worktree` runs each session in its own `git worktree` under
//!   `<state dir>/worktrees`, removed when the session ends (kept when it has uncommitted
//!   changes).
//! - A directory must be trusted before a session starts in it ([`crate::trust`]): an untrusted
//!   one is asked about at a terminal, and refused (`workspace_untrusted`) without one.
//! - The spawn mode is saved per project in `<state dir>/projects.json` with the last session of
//!   the directory, which `-c` / `--continue` picks up again and registers with the hub
//!   (`thread_open`) as a session started on this runner.
//!
//! The runner's `--permission-mode` is the mode every session gets, whatever the dispatch
//! asked for: whoever sits at the machine decides how far an agent may go. The bridge applies it
//! (`Config::initial_mode`, an ACP `session/set_mode`) right after the session is attached and
//! before the first prompt; a mode the agent refuses fails the task.
//!
//! A session ends when the hub cancels its idle thread, after `--idle-timeout` (default 2 h)
//! without a task, or when `sm rc close <thread id>` asks for it ([`local`], a unix socket at
//! `<state dir>/control/rc.sock`). Its clean worktree is removed and its slot is free. A later prompt for
//! the thread starts the session again: a worktree is added back on the session's branch
//! (`sm/<name>`) and the agent resumes its ACP session. At start, worktrees under
//! `<state dir>/worktrees` that no session owns are removed when clean and listed in one
//! warning when they have changes.

mod launch;
mod local;
mod names;
mod project;
mod router;
mod session;
mod signin;
mod worktree;

use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sidecar::bridge::files::FilePolicy;
use sidecar::store::Store;

use crate::harness;
use crate::login::{CredentialStore, KeychainCredentials};
use crate::sleep;
use crate::trust::{Asker, Audit, TrustStore};
use crate::tunnel::{ConnectPolicy, Timing, TunnelConfig, tunnel};

pub use self::local::close_session;
pub use self::names::{host_prefix, session_name};
pub use self::project::{LastSession, Projects};
pub use self::signin::Sink;
pub use self::worktree::Worktree;

/// Default `--capacity`.
pub const DEFAULT_CAPACITY: u32 = 32;

/// Default `--idle-timeout`: 2 hours.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// Where a session's files live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnMode {
    /// In the directory the session was asked for.
    SameDir,
    /// In a new `git worktree` of it.
    Worktree,
}

impl SpawnMode {
    /// `same-dir` / `same_dir` / `worktree`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "same-dir" | "same_dir" => Some(Self::SameDir),
            "worktree" => Some(Self::Worktree),
            _ => None,
        }
    }

    /// The tunnel's name for the mode (tunnel.md §3.1).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SameDir => "same_dir",
            Self::Worktree => "worktree",
        }
    }
}

/// How far an agent may go without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    Default,
    AcceptEdits,
    Plan,
    BypassPermissions,
}

impl PermissionMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "default" => Some(Self::Default),
            "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "bypassPermissions" => Some(Self::BypassPermissions),
            _ => None,
        }
    }

    /// How strict the mode is: `plan` < `default` < `acceptEdits` < `bypassPermissions` by how
    /// much the agent may do without asking, so a lower rank is the stricter mode.
    fn rank(self) -> u8 {
        match self {
            Self::Plan => 0,
            Self::Default => 1,
            Self::AcceptEdits => 2,
            Self::BypassPermissions => 3,
        }
    }

    /// The mode a remotely requested `requested` runs in on a machine whose local mode is
    /// `self` (plan §4.10, "the local permission mode applies"): the request when it is the
    /// same or stricter, otherwise the local mode. An unknown request gets the local mode.
    pub fn capped(self, requested: &str) -> Self {
        match Self::parse(requested) {
            Some(requested) if requested.rank() <= self.rank() => requested,
            _ => self,
        }
    }

    /// The session modes a remote command may put a running session in on a machine whose local
    /// mode is `self`, by ACP id: `None` when that is every mode an agent has. `dontAsk` refuses
    /// what `default` would ask, so it is never looser. Modes of an agent's own are not known to
    /// be as strict, so they are left out.
    pub(crate) fn allows(self) -> Option<Vec<String>> {
        const ALL: [PermissionMode; 3] = [
            PermissionMode::Plan,
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
        ];
        if self == Self::BypassPermissions {
            return None;
        }
        let mut ids: Vec<String> = ALL
            .into_iter()
            .filter(|mode| mode.rank() <= self.rank())
            .map(|mode| mode.as_str().to_owned())
            .collect();
        ids.push("dontAsk".to_owned());
        Some(ids)
    }

    /// The ACP session mode id.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
        }
    }

    /// Records the mode a thread's session runs in, in the session's directory, so an idle-close
    /// reopen starts it in the same mode.
    pub(crate) fn save(self, session_dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(session_dir)?;
        std::fs::write(session_dir.join(MODE_RECORD), self.as_str())
    }

    /// The mode the session was last in: the one picked while it ran, else the one recorded by
    /// [`PermissionMode::save`]; `None` when there is no (valid) record. A picked mode that is
    /// not one of these is the agent's own, and it is asked in `default` until it has that one.
    pub(crate) fn load(session_dir: &std::path::Path) -> Option<Self> {
        let picked = sidecar::bridge::Picks::load(&session_dir.join(PICKS_RECORD))
            .and_then(|picks| picks.mode);
        if let Some(mode) = picked {
            return Some(Self::parse(&mode).unwrap_or(Self::Default));
        }
        let text = std::fs::read_to_string(session_dir.join(MODE_RECORD)).ok()?;
        Self::parse(text.trim())
    }
}

/// The record of a thread's effective permission mode, in the session's directory.
const MODE_RECORD: &str = "permission_mode";
/// What a person picked for the running session (`sidecar::bridge::Picks`), beside it.
const PICKS_RECORD: &str = "picks.json";

/// Everything `sm rc` needs. [`RcArgs::parse`] fills the flags; `sm` fills the environment.
pub struct Options {
    /// The stored machine login (hub, machine id, credential).
    pub credentials: CredentialStore,
    /// The runner's state directory (tunnel outbox, sessions, worktrees, `projects.json`).
    pub state_dir: PathBuf,
    /// The current directory: the project `--spawn` is saved for and `-c` looks up.
    pub cwd: PathBuf,
    /// The home directory (local MCP servers, `~/.local/bin` for harness discovery).
    pub home: PathBuf,
    /// `PATH`, where harnesses are looked for.
    pub path_env: OsString,
    /// `--spawn`; `None`: the project's saved mode, else same-dir.
    pub spawn: Option<SpawnMode>,
    /// `--capacity`: most sessions with a running task at once.
    pub capacity: u32,
    pub permission_mode: PermissionMode,
    /// `--name-prefix`.
    pub name_prefix: String,
    /// `-c` / `--continue`.
    pub continue_last: bool,
    /// `--idle-timeout`: a session without a task for this long ends.
    pub idle_timeout: Duration,
    pub timing: Timing,
    /// Where the hub's web address for the phone (QR and URL) is printed: at start and on
    /// `SIGUSR1`. `None`: nothing is printed (see [`signin`]).
    pub signin: Option<Sink>,
    /// The trust question of an untrusted directory. `None`: no terminal, so such a dispatch is
    /// refused.
    pub asker: Option<Asker>,
    /// `--allow-remote-terminal` or the state dir setting (see [`trust::remote_terminal_allowed`]).
    pub allow_remote_terminal: bool,
    /// `--allow-connect` or the state dir setting (see [`trust::connect_allowed`]): serve
    /// `sm connect` pipes from the owner's other machines (docs/specs/connect.md).
    pub allow_connect: bool,
    /// A sandbox runner (M4-007b): its first prompts wait for the workspace's repos, and the
    /// first prompt of its launch thread gets the issue seed of `<state dir>/repos` ([`launch`]).
    /// `None` (`sm rc`): nothing is held or seeded.
    pub launch: Option<SandboxLaunch>,
}

/// What a sandbox runner knows of its workspace's launch (M4-007b).
#[derive(Debug, Clone)]
pub struct SandboxLaunch {
    /// Whether the repos are cloned yet (`sidecar::repo::spawn_from_env`).
    pub repos_ready: sidecar::repo::Readiness,
    /// The thread the workspace was launched with (`SM_LAUNCH_THREAD`): only its first task gets
    /// the issue seed. `None`: the workspace was made without a task, and the seed goes to the
    /// first task the sandbox is given.
    pub launch_thread: Option<String>,
}

/// The flags of `sm rc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcArgs {
    pub hub: Option<String>,
    pub spawn: Option<SpawnMode>,
    pub capacity: u32,
    pub permission_mode: PermissionMode,
    pub name_prefix: Option<String>,
    pub continue_last: bool,
    pub idle_timeout: Duration,
    /// `--allow-remote-terminal`.
    pub allow_remote_terminal: bool,
    /// `--allow-connect`.
    pub allow_connect: bool,
    /// `--app`: the Laelaps Mac app started it ([`crate::app_host`]).
    pub app: bool,
    /// `--dir`, with `--app` only: the folder the person chose in the app for tasks on this Mac.
    pub dir: Option<PathBuf>,
}

/// `90`, `90s`, `15m` or `2h`.
fn parse_duration(text: &str) -> Option<Duration> {
    let (digits, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, "s"),
    };
    let n: u64 = digits.parse().ok().filter(|n| *n > 0)?;
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    n.checked_mul(factor).map(Duration::from_secs)
}

pub const RC_USAGE: &str = "usage: laelaps rc [--hub <url>] [--spawn same-dir|worktree] [--capacity <n>] \
[--permission-mode default|acceptEdits|plan|bypassPermissions] [--name-prefix <prefix>] \
[--idle-timeout <n>[s|m|h]] [-c|--continue] [--allow-remote-terminal] [--allow-connect] [--app [--dir <dir>]]";

impl RcArgs {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut parsed = Self {
            hub: None,
            spawn: None,
            capacity: DEFAULT_CAPACITY,
            permission_mode: PermissionMode::Default,
            name_prefix: None,
            continue_last: false,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            allow_remote_terminal: false,
            allow_connect: false,
            app: false,
            dir: None,
        };
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let mut value = |name: &str| -> Result<&String> {
                args.next()
                    .ok_or_else(|| anyhow!("{name} needs a value\n{RC_USAGE}"))
            };
            match flag.as_str() {
                "--hub" => parsed.hub = Some(value("--hub")?.clone()),
                "--spawn" => {
                    let text = value("--spawn")?;
                    parsed.spawn = Some(SpawnMode::parse(text).ok_or_else(|| {
                        anyhow!("--spawn takes same-dir or worktree, not {text:?}")
                    })?);
                }
                "--capacity" => {
                    let text = value("--capacity")?;
                    parsed.capacity =
                        text.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
                            anyhow!("--capacity takes a number above 0, not {text:?}")
                        })?;
                }
                "--permission-mode" => {
                    let text = value("--permission-mode")?;
                    parsed.permission_mode = PermissionMode::parse(text).ok_or_else(|| {
                        anyhow!(
                            "--permission-mode takes default, acceptEdits, plan or \
                             bypassPermissions, not {text:?}"
                        )
                    })?;
                }
                "--name-prefix" => {
                    let text = value("--name-prefix")?;
                    parsed.name_prefix = Some(names::sanitize(text).ok_or_else(|| {
                        anyhow!("--name-prefix needs letters, digits or '-', not {text:?}")
                    })?);
                }
                "--idle-timeout" => {
                    let text = value("--idle-timeout")?;
                    parsed.idle_timeout = parse_duration(text).ok_or_else(|| {
                        anyhow!("--idle-timeout takes a number with s, m or h (2h), not {text:?}")
                    })?;
                }
                "-c" | "--continue" => parsed.continue_last = true,
                "--allow-remote-terminal" => parsed.allow_remote_terminal = true,
                "--allow-connect" => parsed.allow_connect = true,
                "--app" => parsed.app = true,
                "--dir" => parsed.dir = Some(PathBuf::from(value("--dir")?)),
                other => bail!("unknown flag {other:?}\n{RC_USAGE}"),
            }
        }
        // At a terminal the folder is the one it stands in, and trusting it is a question.
        if parsed.dir.is_some() && !parsed.app {
            bail!("--dir goes with --app\n{RC_USAGE}");
        }
        Ok(parsed)
    }
}

/// Runs the server until `shutdown` completes (or the tunnel stops for good). Attachments are
/// fetched under [`FilePolicy::default`].
pub async fn run(options: Options, shutdown: impl Future<Output = ()>) -> Result<()> {
    run_with(options, FilePolicy::default(), None, shutdown).await
}

/// [`run`], and `session_started` gets the link (`<hub>/t/<thread id>`) of each session as it starts.
pub async fn run_announcing(
    options: Options,
    session_started: Sink,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    run_with(
        options,
        FilePolicy::default(),
        Some(session_started),
        shutdown,
    )
    .await
}

/// TEST ONLY: [`run`] with another attachment policy, such as
/// [`FilePolicy::loopback_for_tests`]. Compiled only with the `test-support` feature.
#[cfg(feature = "test-support")]
pub async fn run_with_file_policy(
    options: Options,
    file_policy: FilePolicy,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    run_with(options, file_policy, None, shutdown).await
}

/// In a cloud workspace, the base the hub's own attachment links are fetched from: the
/// workspace's own way to the hub (`http://hub.internal`), because the sandbox cannot reach the
/// hub's public address (Dec 27 live test). `None` on any other machine, and for any other hub.
fn sandbox_hub_attachments(mode: crate::host::HostMode, hub: &str) -> Option<reqwest::Url> {
    if mode != crate::host::HostMode::Sandbox {
        return None;
    }
    // The tunnel's `ws://` form maps to http, as `signin::http_base` maps it.
    let hub = hub.trim();
    let http = match (hub.strip_prefix("ws://"), hub.strip_prefix("wss://")) {
        (Some(rest), _) => format!("http://{rest}"),
        (_, Some(rest)) => format!("https://{rest}"),
        _ => hub.to_owned(),
    };
    let base = reqwest::Url::parse(&http).ok()?;
    base.host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case(crate::host::SANDBOX_HUB_HOST))
        .then_some(base)
}

async fn run_with(
    options: Options,
    file_policy: FilePolicy,
    session_started: Option<Sink>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let login = options
        .credentials
        .load()?
        .ok_or_else(|| anyhow!("not logged in: run `sm login --hub <url>`"))?;
    let found = harness::discover(&options.path_env, &options.home);
    let projects = Projects::new(&options.state_dir);
    std::fs::create_dir_all(&options.state_dir)
        .with_context(|| format!("create {}", options.state_dir.display()))?;
    // Held until `run` ends: the socket is removed with it.
    let (_control, local_requests) = local::Listener::bind(&options.state_dir)?;

    let spawn = match options.spawn {
        Some(mode) => {
            projects.set_spawn_mode(&options.cwd, mode)?;
            mode
        }
        None => projects
            .spawn_mode(&options.cwd)
            .unwrap_or(SpawnMode::SameDir),
    };

    // Before any session exists, so every worktree here is a leftover; `-c` still needs the
    // worktree of the last session.
    let keep: Vec<PathBuf> = options
        .continue_last
        .then(|| projects.last_session(&options.cwd))
        .flatten()
        .map(|last| vec![last.cwd])
        .unwrap_or_default();
    worktree::sweep(&options.state_dir.join("worktrees"), &keep).await;

    let mut capabilities = harness::capabilities(&found, options.capacity);
    // The machine's local mode caps what a remote request may ask for; the composer reads it.
    capabilities.features.push(format!(
        "permission_mode:{}",
        options.permission_mode.as_str()
    ));
    capabilities
        .features
        .extend(harness::teumi_feature(&found).await);
    // Dec 29: a new id for each start of this process, so the hub can tell a restart (whatever
    // the old process had taken is lost) from a reconnect.
    capabilities.features.push(format!("boot:{}", boot_id()));
    // The saved / chosen mode first: it is the one a dispatch without a preference gets.
    capabilities
        .spawn
        .sort_by_key(|mode| mode != spawn.as_str());
    // The agents the user listed with `sm relay add` (M2B-018): only these may be relayed.
    let relayed = crate::relay::load(&options.state_dir);
    capabilities.relays = relayed.clone();
    let config = TunnelConfig {
        hub_ws_base: login.hub.clone(),
        machine_id: login.machine_id.clone(),
        runner_version: env!("CARGO_PKG_VERSION").to_owned(),
        capabilities,
        timing: options.timing,
    };
    let tunnel_store = Arc::new(Store::open(&options.state_dir).context("open the sidecar store")?);
    let credentials = KeychainCredentials::new(options.credentials);
    let signin_task = options
        .signin
        .map(|sink| signin::spawn(sink, login.clone()));
    let (client, sink, commands) = tunnel(config, tunnel_store, credentials);
    // M6-001: a sandbox made from repos pushes them and opens its pull requests when a run
    // finishes (`SM_REPOS`; the clones and `repos/` are M4-003's, see `run_sandbox`).
    if crate::host::mode() == crate::host::HostMode::Sandbox {
        crate::pulls::install(
            &sink,
            options.cwd.clone(),
            options.state_dir.join("repos"),
            Some(crate::host::HARNESS_USER.to_owned()),
        );
    }
    // Dec 29: a run this runner had open when it stopped (a restart, a crash, a wake) is lost
    // with its agent. Each one goes up as `run_lost`, and the hub ends it, so the task does not
    // stay on Working for good.
    report_lost_runs(&options.state_dir, &sink);
    // M1A-012: a sandbox runner checkpoints `/workspace` (shadow commit + the hub's backup) each
    // time a run settles, before its `RunFinished` goes up.
    if crate::host::mode() == crate::host::HostMode::Sandbox {
        crate::checkpoint::sandbox::install(
            &sink,
            sidecar::host::HostKind::Sandbox,
            options.cwd.clone(),
            options.state_dir.clone(),
            &login,
        );
    }
    let client = client.with_connect(options.allow_connect.then(|| {
        tracing::warn!(
            "sm connect is allowed on this machine: your other machines can run commands here"
        );
        ConnectPolicy {
            audit: Audit::new(&options.state_dir),
        }
    }));
    if !relayed.is_empty() {
        tracing::info!(count = relayed.len(), "relaying listed agents for the hub");
    }
    let client = client.with_relays(crate::relay::Relays::new(
        relayed,
        Some(Audit::new(&options.state_dir)),
        crate::relay::client(),
    ));
    // The hook starts before the tunnel runs, so a sleep that comes early is still hinted.
    let sleep_hook = sleep::spawn(client.sleep_hint());
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let client_task = tokio::spawn(client.run(async {
        let _ = stop_rx.await;
    }));
    // The local audit log goes up too (tunnel.md §3.6c); the task ends with the client.
    tokio::spawn(crate::tunnel::ship_audit(
        options.state_dir.clone(),
        sink.clone(),
        crate::tunnel::SHIP_EVERY,
    ));

    if options.allow_remote_terminal {
        tracing::warn!("remote terminal is allowed on this machine");
    }
    let trust = TrustStore::new(&options.state_dir, &options.home);
    let audit = Audit::new(&options.state_dir);

    let mut file_policy = file_policy;
    file_policy.hub_attachments = sandbox_hub_attachments(crate::host::mode(), &login.hub);

    let launch = options.launch.map(|plan| {
        launch::Launch::new(
            plan.repos_ready,
            options.state_dir.join("repos"),
            launch::HOLD_BOUND,
            plan.launch_thread,
        )
        .settling({
            let (state_dir, root) = (options.state_dir.clone(), options.cwd.clone());
            Box::new(move || {
                let harness = Some(crate::host::HARNESS_USER.to_owned());
                crate::launch_branch::settle(&state_dir, &root, harness)
            })
        })
    });
    let mut router = router::Router::new(
        router::Context {
            hub: login.hub.clone(),
            machine_id: login.machine_id,
            state_dir: options.state_dir,
            cwd: options.cwd,
            home: options.home,
            found,
            spawn,
            capacity: usize::try_from(options.capacity).unwrap_or(usize::MAX),
            permission_mode: options.permission_mode,
            name_prefix: options.name_prefix,
            idle_timeout: options.idle_timeout,
            trust,
            audit,
            asker: options.asker,
            file_policy,
            session_started,
            launch,
        },
        sink,
        commands,
        projects,
        local_requests,
    );
    router.start_omp_bridge();
    let result = router
        .run(options.continue_last, shutdown, client_task, stop_tx)
        .await;
    sleep_hook.abort();
    if let Some(task) = signin_task {
        task.abort();
    }
    result
}

/// `state_dir/sessions/<thread id>`: the sidecar store of one session.
/// The file the Workspace DO writes in the runner's state when a wake could not bring back the
/// sign-in the workspace was given (Dec 29; workers/workspace `LOGIN_MISSING_FILE`).
pub const LOGIN_MISSING_FILE: &str = "login-missing";

/// Whether the workspace lost the sign-in it was given ([`LOGIN_MISSING_FILE`]).
pub(crate) fn login_missing(state_dir: &Path) -> bool {
    state_dir.join(LOGIN_MISSING_FILE).exists()
}

pub(crate) fn session_dir(state_dir: &Path, thread_id: &str) -> PathBuf {
    state_dir.join("sessions").join(thread_id)
}

/// An id for this start of the process: the start time and the process id, in hex. Never a
/// secret, and not stable across starts on purpose.
fn boot_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}{:x}", std::process::id())
}

/// The `run_lost` events for the runs an earlier process of this runner left open: each task
/// a thread's store still has as `running` (a paused one waits on an answer, and the bridge
/// ends it when it reopens). Each is marked `failed` in its store, so it goes up once.
pub(crate) fn lost_runs(state_dir: &Path, now_ms: u64) -> Vec<protocol::turn_event::Envelope> {
    let Ok(dirs) = std::fs::read_dir(state_dir.join("sessions")) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for dir in dirs.flatten() {
        let Some(thread_id) = dir.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !protocol::turn_event::is_valid_id(&thread_id)
            || !dir.path().join(sidecar::store::DB_FILE).exists()
        {
            continue;
        }
        let tasks = Store::open(&dir.path()).and_then(|store| {
            let lost: Vec<String> = store
                .tasks_for_thread(&thread_id)?
                .into_iter()
                .filter(|task| task.state == "running")
                .map(|task| task.task_id)
                .collect();
            for task_id in &lost {
                store.upsert_task(task_id, &thread_id, "failed")?;
            }
            Ok(lost)
        });
        match tasks {
            Ok(tasks) => events.extend(tasks.into_iter().map(|task_id| {
                tracing::warn!(%thread_id, %task_id, "a run was open when the runner stopped");
                protocol::turn_event::Envelope::new(
                    thread_id.clone(),
                    None,
                    None,
                    protocol::turn_event::format_timestamp(now_ms),
                    protocol::turn_event::Custom {
                        name: protocol::turn_event::Custom::RUN_LOST.to_owned(),
                        value: serde_json::json!({ "task_id": task_id })
                            .as_object()
                            .cloned()
                            .unwrap_or_default(),
                    },
                )
            })),
            Err(error) => tracing::warn!(%error, %thread_id, "could not read a thread's store"),
        }
    }
    events
}

fn report_lost_runs(state_dir: &Path, sink: &crate::tunnel::TunnelSink) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let events = lost_runs(state_dir, now_ms);
    if !events.is_empty()
        && let Err(error) = sink.send_events(&events)
    {
        tracing::warn!(%error, "could not report the runs lost in a restart");
    }
}

#[cfg(test)]
mod file_policy_tests {
    use super::FilePolicy;

    /// The policy `run` uses in every build: `http` and loopback are refused.
    #[test]
    fn the_production_policy_refuses_loopback() {
        assert!(!FilePolicy::default().allows_loopback());
    }

    /// Dec 27 live test: a photo in a cloud workspace failed with "host resolves to a
    /// non-public address". Only a sandbox whose hub is `hub.internal` fetches the hub's links
    /// through it; a computer, or any other hub, keeps the public rules.
    #[test]
    fn only_a_sandbox_on_hub_internal_fetches_attachments_through_it() {
        use crate::host::HostMode;
        let base = super::sandbox_hub_attachments(HostMode::Sandbox, "ws://hub.internal")
            .expect("a sandbox on hub.internal");
        assert_eq!(base.as_str(), "http://hub.internal/");
        assert!(super::sandbox_hub_attachments(HostMode::Local, "ws://hub.internal").is_none());
        assert!(
            super::sandbox_hub_attachments(HostMode::Sandbox, "wss://hub.example.com").is_none()
        );
        assert!(FilePolicy::default().hub_attachments.is_none());
    }

    /// The loopback policy is built only by the `test-support` constructor, so a build without
    /// the feature has no way to make one.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_loopback_policy_comes_only_from_the_test_constructor() {
        let policy = FilePolicy::loopback_for_tests(1024);
        assert!(policy.allows_loopback());
        assert_eq!(policy.max_bytes, 1024);
    }
}

#[cfg(test)]
mod lost_run_tests {
    use super::*;

    #[test]
    fn a_run_left_open_by_an_earlier_process_goes_up_once_as_run_lost() {
        let state = tempfile::tempdir().unwrap();
        let dir = session_dir(state.path(), "th_1");
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        store.upsert_task("tk_done", "th_1", "completed").unwrap();
        store.upsert_task("tk_paused", "th_1", "paused").unwrap();
        store.upsert_task("tk_open", "th_1", "running").unwrap();
        drop(store);
        // Not a thread's folder.
        std::fs::create_dir_all(state.path().join("sessions").join("not a thread")).unwrap();

        let events = lost_runs(state.path(), 1_000);
        assert_eq!(events.len(), 1);
        let json = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(json["thread_id"], "th_1");
        assert!(json["task_id"].is_null() && json["run_id"].is_null());
        assert_eq!(json["event"]["type"], "Custom");
        assert_eq!(json["event"]["name"], "run_lost");
        assert_eq!(json["event"]["value"]["task_id"], "tk_open");
        // Once: the next start finds nothing.
        assert!(lost_runs(state.path(), 2_000).is_empty());
        let tasks = Store::open(&dir).unwrap().tasks_for_thread("th_1").unwrap();
        let open = tasks.iter().find(|t| t.task_id == "tk_open").unwrap();
        assert_eq!(open.state, "failed");
        let paused = tasks.iter().find(|t| t.task_id == "tk_paused").unwrap();
        assert_eq!(paused.state, "paused");
    }

    #[test]
    fn without_sessions_nothing_is_lost() {
        let state = tempfile::tempdir().unwrap();
        assert!(lost_runs(state.path(), 1_000).is_empty());
    }
}
