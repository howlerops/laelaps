//! `cli e2e wake`: a message to a task whose cloud workspace went to sleep runs when the
//! workspace wakes (M0-011, the Dec 27 live run).
//!
//! The stack of `e2e tracer` ([`super::tracer`]): the hub bundle built with worker-build, the D1
//! migrations, and `wrangler dev --local` on a free port. The runner is `sm --host sandbox` as
//! `runner::main` sets it up (same-dir sessions, bypass mode, the repos gate already open), in
//! process. Its harness is a stub `opencode` on a fake PATH that runs this binary as the agent
//! (`e2e wake-agent`: acp-mock, one reply per agent process).
//!
//! The run, as a sleeping workspace lives it:
//! 1. The thread is created with its first message; that task finishes.
//! 2. The runner stops, as the container does when the workspace sleeps. Its state directory
//!    stays, as the sleep backup keeps it; the hub shows the machine offline.
//! 3. The phone sends a second message while the machine is away: the hub answers `started`.
//! 4. A new runner starts on the same state, as a wake restores it, and reconnects with the
//!    resume token it went to sleep with.
//!
//! It passes when the second task starts and finishes on the woken runner and the hub's task
//! index no longer reads it as running, which is what the phone's task list shows.

use super::stack;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, ensure};
use client_core::{Applied, CreateThread, FirstPrompt, Subscription, ThreadSync};
use protocol::tunnel::{ContentPart, Workspace};
use protocol::turn_event::Event;
use runner::login::{CredentialStore, Login};
use runner::server::{self, Options, PermissionMode, SpawnMode};
use runner::trust::TrustStore;
use runner::tunnel::Timing;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::tracer::{self, TempDir};

const DEV_TOKEN: &str = "dev";
/// The harness name the runner advertises for the stub `opencode`; the thread's `agent`.
const AGENT_ID: &str = "opencode";
const AGENT_DIR_ENV: &str = "SM_WAKE_E2E_DIR";
const WAIT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Each agent process answers one turn: the first runner's agent the first message, the woken
/// runner's agent (after `session/load`) the second.
const SCRIPT: &str = r#"{"turns":[{"steps":[{"text":"done"}]}]}"#;

static KEYS: AtomicU64 = AtomicU64::new(0);

/// Entry point for `cli e2e wake`.
pub async fn run() -> Result<()> {
    let started = Instant::now();
    let work = TempDir::create()?;
    let result = tokio::select! {
        result = stack(&work) => result,
        () = tracer::interrupted() => Err(anyhow!("interrupted; stopping wrangler")),
    };
    match &result {
        Ok(()) => println!("PASS e2e wake in {:.1}s", started.elapsed().as_secs_f64()),
        Err(_) => eprintln!(
            "FAIL e2e wake after {:.1}s",
            started.elapsed().as_secs_f64()
        ),
    }
    result
}

async fn stack(work: &TempDir) -> Result<()> {
    stack::local_hub(work, &[], |base| async move { exercise(&base, work).await }).await
}

/// The agent process: `e2e wake-agent`, started by the stub harness. Not a check.
pub async fn agent() -> Result<()> {
    std::env::var_os(AGENT_DIR_ENV).ok_or_else(|| anyhow!("{AGENT_DIR_ENV} is not set"))?;
    let script = acp_mock::Script::from_json(SCRIPT).context("wake acp-mock script")?;
    acp_mock::run(script, tokio::io::stdin(), tokio::io::stdout())
        .await
        .context("acp-mock agent")
}

struct Paths {
    state: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    project: PathBuf,
    credentials: PathBuf,
}

/// The sandbox runner's options (`run_sandbox` in `runner::main`), on `paths`.
fn sandbox_options(paths: &Paths) -> Options {
    Options {
        credentials: CredentialStore::file_only(paths.credentials.clone()),
        state_dir: paths.state.clone(),
        cwd: paths.project.clone(),
        home: paths.home.clone(),
        path_env: OsString::from(&paths.bin),
        spawn: Some(SpawnMode::SameDir),
        capacity: 4,
        permission_mode: PermissionMode::BypassPermissions,
        name_prefix: "sandbox".to_owned(),
        continue_last: false,
        idle_timeout: Duration::from_secs(3600),
        timing: Timing {
            backoff_base: Duration::from_millis(20),
            backoff_cap: Duration::from_millis(200),
            stable_after: Duration::from_secs(3600),
            welcome_timeout: Duration::from_secs(5),
        },
        signin: None,
        asker: None,
        allow_remote_terminal: false,
        allow_connect: false,
        launch: Some(server::SandboxLaunch {
            repos_ready: sidecar::repo::Readiness::ready(),
            launch_thread: None,
        }),
    }
}

struct Runner {
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<()>>,
}

fn start(paths: &Paths) -> Runner {
    let (stop, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(server::run(sandbox_options(paths), async {
        let _ = rx.await;
    }));
    Runner { stop, task }
}

impl Runner {
    async fn stop(self) -> Result<()> {
        let _ = self.stop.send(());
        match tokio::time::timeout(STOP_TIMEOUT, self.task).await {
            Ok(Ok(result)) => result,
            Ok(Err(join)) => Err(anyhow!("runner task: {join}")),
            Err(_) => Err(anyhow!("runner did not stop")),
        }
    }
}

async fn exercise(base: &str, work: &TempDir) -> Result<()> {
    println!("== machine and credential (dev routes)");
    let machine_id = tracer::create_machine(base).await?;
    let credential = mint_credential(base, &machine_id).await?;

    let root = &work.path;
    let paths = Paths {
        state: root.join("state"),
        home: root.join("home"),
        bin: root.join("bin"),
        project: root.join("project"),
        credentials: root.join("credential.json"),
    };
    let mock = root.join("mock");
    for dir in [&paths.state, &paths.home, &paths.bin, &paths.project, &mock] {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    // The agent runs a copy of this binary (a rebuild elsewhere replaces `current_exe()`).
    let agent_dir = root.join("agent");
    fs::create_dir_all(&agent_dir)?;
    let agent_exe = agent_dir.join("cli");
    let source = if Path::new("/proc/self/exe").exists() {
        PathBuf::from("/proc/self/exe")
    } else {
        std::env::current_exe().context("current exe")?
    };
    fs::copy(source, &agent_exe).context("copy the agent binary")?;
    write_stub(&paths.bin, &mock, &root.join("agent.log"), &agent_exe)?;
    CredentialStore::file_only(paths.credentials.clone()).save(&Login {
        hub: base.to_owned(),
        machine_id: machine_id.clone(),
        credential,
    })?;
    TrustStore::new(&paths.state, &paths.home).trust(&paths.project)?;

    let api = format!("{base}/v1");
    let runner = start(&paths);
    let checked = async {
        println!("== 1. the first message runs");
        let thread = create_thread(&api, &machine_id, &paths.project, "tk_first").await?;
        let mut subscription = Subscription::connect(
            &api,
            ThreadSync::new(thread.clone()),
            Some(DEV_TOKEN.to_owned()),
        )
        .await
        .context("subscribe")?;
        wait_for_task(&mut subscription, "tk_first").await?;
        println!("tk_first finished on {thread}");
        Ok::<_, anyhow::Error>((thread, subscription))
    }
    .await;
    let (thread, mut subscription) = match checked {
        Ok(found) => found,
        Err(error) => {
            let _ = runner.stop().await;
            return Err(error);
        }
    };

    println!("== 2. the workspace sleeps: the runner stops, its state stays");
    runner.stop().await.context("the first runner")?;
    wait_presence(&api, &machine_id, "offline").await?;
    println!("{machine_id} is offline");

    println!("== 3. a message while it sleeps");
    send_prompt(&api, &thread, "tk_second").await?;
    println!("the hub took tk_second");

    println!("== 4. the workspace wakes: a runner on the same state");
    let runner = start(&paths);
    let checked = async {
        wait_presence(&api, &machine_id, "online").await?;
        println!("{machine_id} is online again");
        wait_for_task(&mut subscription, "tk_second").await?;
        println!("tk_second started and finished on the woken runner");
        // A thread whose task ended reads idle in the list (`tasks::query::api_status`).
        wait_index(&api, &thread, "idle").await?;
        println!("the task list reads {thread} as idle, not running");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = runner.stop().await;
    checked?;
    stopped
}

/// Reads the thread's events until `task` has started and then finished.
async fn wait_for_task(subscription: &mut Subscription, task: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let mut started = false;
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| {
                anyhow!(
                    "{task} did not end (it {} start)",
                    if started { "did" } else { "did not" }
                )
            })?;
        let applied = tokio::time::timeout(remaining, subscription.next())
            .await
            .map_err(|_| {
                anyhow!(
                    "{task} did not end (it {} start)",
                    if started { "did" } else { "did not" }
                )
            })?
            .context("subscription")?;
        let Applied::Event(envelope) = applied else {
            continue;
        };
        if envelope.task_id.as_deref() != Some(task) {
            continue;
        }
        match &envelope.event {
            Event::RunStarted(_) => started = true,
            Event::RunFinished(_) => {
                ensure!(started, "{task} finished without a RunStarted");
                return Ok(());
            }
            Event::RunError(error) => {
                return Err(anyhow!(
                    "{task} failed: {} {}",
                    error.code.as_deref().unwrap_or("?"),
                    error.message
                ));
            }
            _ => {}
        }
    }
}

/// `GET /v1/machines` until `machine_id` shows `presence`.
async fn wait_presence(api: &str, machine_id: &str, presence: &str) -> Result<()> {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + WAIT;
    loop {
        let body: Value = http
            .get(format!("{api}/machines"))
            .bearer_auth(DEV_TOKEN)
            .send()
            .await
            .context("GET /v1/machines")?
            .json()
            .await
            .context("machines answer")?;
        let now = body["machines"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["machine_id"] == machine_id))
            .map(|row| row["presence"]["state"].clone());
        if now.as_ref().and_then(Value::as_str) == Some(presence) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "{machine_id} never showed {presence}: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `GET /v1/threads` until `thread`'s row reads `status`.
async fn wait_index(api: &str, thread: &str, status: &str) -> Result<()> {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + WAIT;
    loop {
        let body: Value = http
            .get(format!("{api}/threads"))
            .bearer_auth(DEV_TOKEN)
            .send()
            .await
            .context("GET /v1/threads")?
            .json()
            .await
            .context("threads answer")?;
        let row = body["threads"]
            .as_array()
            .and_then(|threads| threads.iter().find(|t| t["thread_id"] == thread).cloned());
        if row.as_ref().and_then(|r| r["status"].as_str()) == Some(status) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "{thread} never read {status}: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn text(text: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text {
        text: text.to_owned(),
    }]
}

/// `POST /v1/threads` with the first message; the thread's id.
async fn create_thread(api: &str, machine_id: &str, project: &Path, task: &str) -> Result<String> {
    let request = CreateThread {
        machine_id: machine_id.to_owned(),
        agent: AGENT_ID.to_owned(),
        workspace: Workspace {
            path: project.to_string_lossy().into_owned(),
            branch: None,
            spawn: Some("same_dir".to_owned()),
        },
        permission_mode: Some("bypassPermissions".to_owned()),
        title: Some("wake e2e".to_owned()),
        prompt: Some(FirstPrompt {
            task_id: task.to_owned(),
            message_id: format!("msg_{task}"),
            parts: text("run the demo"),
        }),
    };
    let created = client_core::create_thread(api, Some(DEV_TOKEN), &new_key("thread"), &request)
        .await
        .context("POST /v1/threads")?;
    Ok(created.thread_id)
}

/// `POST /v1/threads/{id}/prompts` through `client_core::send_prompt`.
async fn send_prompt(api: &str, thread: &str, task: &str) -> Result<()> {
    let prompt = client_core::Prompt {
        task_id: task.to_owned(),
        message_id: format!("msg_{task}"),
        parts: text("run the demo again"),
    };
    client_core::send_prompt(api, Some(DEV_TOKEN), &new_key("prompt"), thread, &prompt)
        .await
        .with_context(|| format!("POST prompts for {task}"))?;
    Ok(())
}

/// The dev machine credential (`POST /v1/dev/machines/{id}/credential`, DEV_FIXTURES only).
async fn mint_credential(base: &str, machine_id: &str) -> Result<String> {
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/dev/machines/{machine_id}/credential"))
        .bearer_auth(DEV_TOKEN)
        .send()
        .await
        .context("POST the dev machine credential")?;
    let status = response.status();
    let answer: Value = response.json().await.context("credential answer")?;
    ensure!(
        status.as_u16() == 201,
        "dev credential answered HTTP {status}: {answer}"
    );
    answer["credential"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("no credential in {answer}"))
}

/// The stub `opencode`: runs this binary as the agent, its stderr in `log`.
fn write_stub(bin: &Path, mock: &Path, log: &Path, exe: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let stub = bin.join("opencode");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\n{AGENT_DIR_ENV}='{}' exec '{}' e2e wake-agent 2>>'{}'\n",
            mock.display(),
            exe.display(),
            log.display()
        ),
    )?;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn new_key(what: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "idk_wake_{what}_{nanos}_{}",
        KEYS.fetch_add(1, Ordering::Relaxed)
    )
}
