//! The `laelaps` runner (also installed as its short name `sm`; src/bin/laelaps.rs runs this file): host modes (local, sandbox), tunnel client, TUI, pairing, server mode.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use runner::app_host;
use runner::login::flow::normalize_hub;
use runner::login::{
    Confirm, CredentialStore, login, logout, real_sleeper, status, terminal_prompter,
};
use runner::qr;
use runner::server::{self, Options, RcArgs};
use runner::trust::{self, Audit, TrustStore};
use runner::tunnel::Timing;

/// Crate name, used by the skeleton smoke test.
pub const CRATE: &str = env!("CARGO_PKG_NAME");

const USAGE: &str = "usage: laelaps [--rc [name]] [--permission-mode <mode>] [--agent <harness>] | laelaps login --hub <url> | laelaps logout | laelaps status | laelaps rc [flags] | \
laelaps rc close <thread id> | laelaps trust <dir> | laelaps untrust <dir> | laelaps relay add|remove|list | laelaps mobile [--hub <url>] | laelaps doctor | \
laelaps setup [provider] | laelaps ui [--hub <url>] [--target <t>] [--safe] | laelaps ui init|check|push|pull|reset|path|migrate|login|logout | laelaps connect <machine> <command> | \
laelaps omp-bridge --listen <socket> | laelaps --host sandbox | laelaps claude-acp|claude-approve|claude-setup-token|claude-exec|claude-plan|openai-borrow|setup-copy|teumi-limit (cloud workspace)\n\
`sm` is the same command, its short name: scripts and sandboxes keep calling `sm`.";
const CONNECT_USAGE: &str = "usage: laelaps connect <machine> <command...>";
const DOCTOR_USAGE: &str = "usage: laelaps doctor";
const SETUP_USAGE: &str = "usage: laelaps setup [provider]";
const MOBILE_USAGE: &str = "usage: laelaps mobile [--hub <url>]";
const LOGIN_USAGE: &str = "usage: laelaps login --hub <url> [--yes]";
const LOGOUT_USAGE: &str = "usage: laelaps logout";
const STATUS_USAGE: &str = "usage: laelaps status";
const CLOSE_USAGE: &str = "usage: laelaps rc close <thread id>";
const OMP_BRIDGE_USAGE: &str = "usage: laelaps omp-bridge --listen <socket> [--thread <id>]";
const TRUST_USAGE: &str = "usage: laelaps trust <dir> | laelaps untrust <dir>";
const HOST_USAGE: &str = "usage: sm --host sandbox (inside a sandbox the hub started)";
const RELAY_USAGE: &str =
    "usage: laelaps relay add <url> | laelaps relay remove <url> | laelaps relay list";

pub(crate) fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `sm --host sandbox` reads its sign-in details from the environment and removes them while
    // the process is still single-threaded, before the async runtime starts any thread.
    let sandbox = match args.as_slice() {
        [flag, mode] if flag == "--host" => match runner::host::HostMode::parse(mode) {
            Some(runner::host::HostMode::Sandbox) => {
                // SAFETY: no other thread exists yet; the runtime is built below.
                let login = unsafe { runner::host::take_sandbox_env() };
                Some(login.map_err(|error| anyhow!(error))?)
            }
            Some(runner::host::HostMode::Local) => {
                bail!("sm --host local is the default: run `sm rc` or `sm`\n{HOST_USAGE}")
            }
            None => bail!("unknown host mode {mode:?}\n{HOST_USAGE}"),
        },
        [flag, ..] if flag == "--host" => bail!("{HOST_USAGE}"),
        _ => None,
    };
    // The Mac app's server finds agents, and they their tools, where the person's terminal does.
    if matches!(args.as_slice(), [rc, flags @ ..] if rc == "rc" && flags.iter().any(|flag| flag == "--app"))
    {
        let shell = std::env::var_os("SHELL");
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = app_host::path_env(&path, shell.as_deref());
        // SAFETY: no other thread uses the environment: the shell's reader only reads its pipe, and
        // the runtime is built below.
        unsafe { std::env::set_var("PATH", path) };
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the async runtime")?;
    match sandbox {
        Some(login) => runtime.block_on(run_sandbox(login)),
        None => runtime.block_on(dispatch(args)),
    }
}

async fn dispatch(args: Vec<String>) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("login") => run_login(&args[1..]).await,
        Some("logout") => run_logout(&args[1..]).await,
        Some("status") => run_status(&args[1..]),
        Some("rc") if args.get(1).map(String::as_str) == Some("close") => {
            run_close(&args[2..]).await
        }
        Some("rc" | "run") => run_rc(&args[1..]).await,
        Some("trust") => run_trust(&args[1..], true),
        Some("untrust") => run_trust(&args[1..], false),
        Some("relay") => run_relay(&args[1..]),
        Some("mobile") => run_mobile(&args[1..]),
        Some("omp-bridge") => run_omp_bridge(&args[1..]).await,
        Some("claude-acp") => run_claude_acp(&args[1..]).await,
        Some("claude-approve") => run_claude_approve(&args[1..]),
        Some("claude-setup-token") => run_claude_setup_token(&args[1..]),
        Some("claude-exec") => run_claude_exec(&args[1..]),
        Some("claude-plan") => {
            runner::claude_code::plan::run(&args[1..]);
        }
        Some("openai-borrow") => std::process::exit(runner::openai_borrow::run(&args[1..])),
        Some("setup-copy") => std::process::exit(runner::setup_copy::run(&args[1..])),
        Some("teumi-limit") => runner::teumi_limit::run(&args[1..]),
        Some("doctor") => run_doctor(&args[1..]),
        Some("setup") => run_setup(&args[1..]),
        Some("connect") => run_connect_cmd(&args[1..]).await,
        Some("ui") => run_ui(&args[1..]).await,
        Some("--version" | "-V") => {
            println!("{CRATE} {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(flag) if flag.starts_with("--") => {
            run_tui(runner::tui::args::TuiArgs::parse(&args)?).await
        }
        Some(other) => bail!("unknown command {other:?}\n{USAGE}"),
        None => run_tui(runner::tui::args::TuiArgs::default()).await,
    }
}

/// `sm [--rc [name]] [--permission-mode <mode>] [--agent <harness>]`: the interactive session
/// (see `runner::tui`). `--rc` shares it with the hub from the start; without it the
/// `autoConnect` setting decides, and `/rc` shares later.
async fn run_tui(args: runner::tui::args::TuiArgs) -> Result<()> {
    let state_dir = state_dir()?;
    runner::tui::host::run(runner::tui::host::Options {
        credentials: CredentialStore::from_env()?,
        settings: runner::settings::load(&state_dir),
        state_dir,
        cwd: std::env::current_dir().context("current directory")?,
        home: std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default(),
        path_env: std::env::var_os("PATH").unwrap_or_default(),
        permission_mode: args.permission_mode,
        rc: args.rc,
        name: args.name,
        agent: args.agent,
    })
    .await
}

/// `sm omp-bridge --listen <socket>`: the local half of the omp bridge (M7-006). Prints the
/// TurnEvents of one omp session as JSON lines.
async fn run_omp_bridge(args: &[String]) -> Result<()> {
    let mut socket = None;
    let mut thread = "th_omp".to_owned();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--listen" => socket = it.next().map(PathBuf::from),
            "--thread" => {
                thread = it
                    .next()
                    .cloned()
                    .ok_or_else(|| anyhow!(OMP_BRIDGE_USAGE))?
            }
            _ => bail!(OMP_BRIDGE_USAGE),
        }
    }
    let socket = socket.ok_or_else(|| anyhow!(OMP_BRIDGE_USAGE))?;
    runner::omp_bridge::listen_and_print(&socket, &thread, std::io::stdout().lock()).await
}

const CLAUDE_ACP_USAGE: &str = "usage: laelaps claude-acp --claude <path>";
const CLAUDE_APPROVE_USAGE: &str = "usage: laelaps claude-approve --socket <path>";

/// The `claude` binary: `--claude <path>` or the first `claude` on `PATH`.
fn claude_binary(args: &[String]) -> Result<PathBuf> {
    if let [flag, path, ..] = args
        && flag == "--claude"
    {
        return Ok(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("claude"))
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("claude is not on PATH"))
}

fn claude_config_dir() -> PathBuf {
    runner::claude_code::config_dir_from(std::env::var_os("CLAUDE_CONFIG_DIR"))
}

/// `sm claude-acp --claude <path>`: Claude Code as an ACP agent (runner::claude_code::adapter),
/// the `claude-code` harness the runner starts for a task.
async fn run_claude_acp(args: &[String]) -> Result<()> {
    let claude = match args {
        [flag, path] if flag == "--claude" => PathBuf::from(path),
        _ => bail!(CLAUDE_ACP_USAGE),
    };
    let run_dir = std::env::temp_dir().join(format!(
        "laelaps-claude-{}-{:08x}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let opts = runner::claude_code::adapter::Options {
        claude,
        sm: std::env::current_exe().context("this program's path")?,
        config_dir: claude_config_dir(),
        run_dir: run_dir.clone(),
    };
    let result =
        runner::claude_code::adapter::run(opts, tokio::io::stdin(), tokio::io::stdout()).await;
    let _ = std::fs::remove_dir_all(&run_dir);
    result
}

/// `sm claude-approve --socket <path>`: the MCP server of Claude Code's permission prompt tool.
fn run_claude_approve(args: &[String]) -> Result<()> {
    match args {
        [flag, socket] if flag == "--socket" => {
            runner::claude_code::approve::serve(std::path::Path::new(socket))
        }
        _ => bail!(CLAUDE_APPROVE_USAGE),
    }
}

/// `sm claude-setup-token [--claude <path>]`: the workspace terminal's `setup-token` program.
fn run_claude_setup_token(args: &[String]) -> Result<()> {
    let code =
        runner::claude_code::token::run_setup_token(&claude_binary(args)?, &claude_config_dir())?;
    std::process::exit(code);
}

/// `sm claude-exec [--claude <path>] [-- args...]`: the terminal's `claude` and `continue`.
fn run_claude_exec(args: &[String]) -> Result<()> {
    let (claude, rest) = match args {
        [flag, path, rest @ ..] if flag == "--claude" => (PathBuf::from(path), rest),
        rest => (claude_binary(&[])?, rest),
    };
    let rest = match rest {
        [dash, rest @ ..] if dash == "--" => rest,
        rest => rest,
    };
    Err(runner::claude_code::token::run_claude(
        &claude,
        &claude_config_dir(),
        rest,
    ))
}

/// `sm login --hub <url>`: pair this machine with a hub by device code.
async fn run_login(args: &[String]) -> Result<()> {
    let is_yes = |arg: &String| arg == "--yes" || arg == "-y";
    let (hub, yes) = match args {
        [flag, url] if flag == "--hub" => (url.as_str(), false),
        [flag, url, yes] if flag == "--hub" && is_yes(yes) => (url.as_str(), true),
        [yes, flag, url] if flag == "--hub" && is_yes(yes) => (url.as_str(), true),
        _ => bail!("{LOGIN_USAGE}"),
    };
    let confirm = if yes {
        Confirm::Yes
    } else {
        Confirm::Ask(terminal_prompter())
    };
    let store = CredentialStore::from_env()?;
    login(
        hub,
        &store,
        &mut std::io::stdout(),
        &real_sleeper(),
        &confirm,
    )
    .await?;
    Ok(())
}

/// `sm logout`: revokes this machine at the hub, then forgets the stored credential (keychain and
/// file). The credential is wiped even when the hub cannot be reached.
async fn run_logout(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        bail!("{LOGOUT_USAGE}");
    }
    logout(&CredentialStore::from_env()?, &mut std::io::stdout()).await
}

/// `sm status`: the stored hub, machine id and whether a credential is present. Never the
/// credential.
fn run_status(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        bail!("{STATUS_USAGE}");
    }
    status(&CredentialStore::from_env()?, &mut std::io::stdout())
}

/// `sm connect <machine> <command...>`: runs `command` with `sh -c` on another machine of
/// the same person, through the hub, like `ssh host command` (SPEC-008, docs/specs/connect.md).
/// The words after the machine join with spaces, as ssh does. Stdout carries only the command's
/// output; the exit code is the remote one, or 255 when the pipe fails.
async fn run_connect_cmd(args: &[String]) -> Result<()> {
    let [machine, rest @ ..] = args else {
        bail!("{CONNECT_USAGE}");
    };
    if rest.is_empty() || machine.starts_with('-') {
        bail!("{CONNECT_USAGE}");
    }
    let login = CredentialStore::from_env()?
        .load()?
        .ok_or_else(|| anyhow!("not logged in: run `sm login --hub <url>`"))?;
    let target = runner::tunnel::ConnectTarget::new(&login.hub, machine, login.credential)
        .map_err(|e| anyhow!(e))?;
    let code = runner::tunnel::run_connect(
        &target,
        &rest.join(" "),
        tokio::io::stdin(),
        tokio::io::stdout(),
        tokio::io::stderr(),
    )
    .await;
    std::process::exit(code)
}

/// `sm rc [flags]` (`sm run` is the same command): the server mode (see `runner::server`). Keeps
/// this machine's tunnel up and runs the sessions the hub dispatches, until Ctrl-C.
async fn run_rc(args: &[String]) -> Result<()> {
    let rc = RcArgs::parse(args)?;
    let credentials = CredentialStore::from_env()?;
    let login = credentials
        .load()?
        .ok_or_else(|| anyhow!("not logged in: run `sm login --hub <url>`"))?;
    if let Some(hub) = &rc.hub
        && normalize_hub(&login.hub)? != normalize_hub(hub)?
    {
        bail!("this machine is logged in to {}, not {hub}", login.hub);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let state_dir = state_dir()?;
    let cwd = if rc.app {
        app_host::work_dir(&state_dir, &home, rc.dir.as_deref())?
    } else {
        std::env::current_dir().context("current directory")?
    };
    // The trust question needs a terminal to ask at; a machine run without one refuses an
    // untrusted directory.
    let terminal = !rc.app && std::io::IsTerminal::is_terminal(&std::io::stdin());
    let prompt = qr::Prompt::default();
    let asker = terminal.then(|| trust::terminal_asker(prompt.clone()));
    // On a terminal the spacebar shows the QR of the latest session. The raw mode lasts until this
    // returns, errors included.
    let _raw = qr::keys::RawMode::enable(terminal)?;
    let latest = qr::Latest::default();
    if _raw.is_some() {
        let latest = latest.clone();
        // Detached: a read blocked on stdin does not hold the process up at exit.
        std::thread::spawn(move || {
            let _ = qr::keys::pump(
                std::io::stdin().lock(),
                &latest,
                &prompt,
                &mut std::io::stdout(),
            );
        });
    }
    let session_latest = latest;
    let session_started: server::Sink = std::sync::Arc::new(move |url: &str| {
        use std::io::Write;
        session_latest.set(url);
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "session: {url}");
        let _ = out.flush();
    });
    let options = Options {
        credentials,
        allow_remote_terminal: trust::remote_terminal_allowed(&state_dir, rc.allow_remote_terminal),
        allow_connect: trust::connect_allowed(&state_dir, rc.allow_connect),
        state_dir,
        cwd,
        home,
        path_env: std::env::var_os("PATH").unwrap_or_default(),
        spawn: rc.spawn,
        capacity: rc.capacity,
        permission_mode: rc.permission_mode,
        name_prefix: rc.name_prefix.unwrap_or_else(server::host_prefix),
        continue_last: rc.continue_last,
        idle_timeout: rc.idle_timeout,
        timing: Timing::default(),
        // The terminal gets the hub's web address for the phone, as a QR code and a URL.
        signin: (!rc.app).then(|| -> server::Sink {
            std::sync::Arc::new(|block: &str| {
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(block.as_bytes());
                let _ = out.flush();
            })
        }),
        asker,
        launch: None,
    };
    let app = rc.app;
    server::run_announcing(options, session_started, async move {
        if app {
            app_host::app_gone(std::io::stdin()).await;
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    })
    .await
}

/// `sm --host sandbox`: the runner inside a Cloudflare sandbox the hub started (M1A-016). It
/// serves like `sm rc`, with the login the hub handed over in memory only, the workspace
/// (`SM_WORKSPACE`, else the current directory) trusted, sessions in that directory, no terminal
/// and no phone sign-in link. Harnesses run as the `harness` user.
async fn run_sandbox(login: runner::login::Login) -> Result<()> {
    runner::host::set_mode(runner::host::HostMode::Sandbox);
    // The harness user owns /workspace: the per-turn shadow commits run as it (M1A-012).
    runner::checkpoint::set_run_as(runner::host::HARNESS_USER);
    let woke = runner::host::wake_marker(|name| std::env::var(name).ok()).is_some();
    if let Some(marker) = runner::host::wake_marker(|name| std::env::var(name).ok()) {
        // A wake: the Workspace DO is restoring our state; resume only once it is back.
        if runner::host::wait_for_wake(&marker, runner::host::WAKE_WAIT).await {
            tracing::info!("sandbox runner waking with its restored state");
        } else {
            tracing::warn!("no restore after a wake; starting fresh");
        }
    }
    let state_dir = state_dir()?;
    if woke {
        // Each thread hears with its next prompt what the sleep stopped (Dec 29).
        runner::wake_note::arm(&state_dir);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let workspace = match std::env::var_os("SM_WORKSPACE").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_dir().context("current directory")?,
    };
    let store = TrustStore::new(&state_dir, &home);
    let audit = Audit::new(&state_dir);
    let root = trust::grant(&store, &audit, &workspace, "sm --host sandbox")
        .with_context(|| format!("trust {}", workspace.display()))?;
    tracing::info!(machine = %login.machine_id, "sandbox runner starting");
    // The workspace's repos (M4-003, `SM_REPOS`): cloned as the harness user on a thread of
    // their own, so the tunnel below does not wait. A wake finds them restored and skips them.
    // The report and the first prompt go to the runner's state (`repos/`), which the harness
    // cannot write and the sleep backup keeps.
    // M4-007b: the first prompts wait until the clones are done (`server::launch`).
    let repos_ready = sidecar::repo::spawn_from_env(
        workspace.clone(),
        state_dir.join("repos"),
        Some(runner::host::HARNESS_USER.to_owned()),
    );
    let options = Options {
        credentials: CredentialStore::in_memory(&login),
        allow_remote_terminal: false,
        allow_connect: false,
        state_dir,
        cwd: workspace,
        home,
        path_env: std::env::var_os("PATH").unwrap_or_default(),
        spawn: Some(server::SpawnMode::SameDir),
        capacity: RcArgs::parse(&[])?.capacity,
        // M4-014a: a cloud workspace's own mode lets a task ask no questions (the hub's default
        // for one); a task that asks for `default`, `acceptEdits` or `plan` still gets it.
        permission_mode: server::PermissionMode::BypassPermissions,
        name_prefix: "sandbox".to_owned(),
        continue_last: false,
        idle_timeout: RcArgs::parse(&[])?.idle_timeout,
        timing: Timing::default(),
        signin: None,
        // M4-016a: a one-repo task starts in its repo, a folder under the workspace: trusted like
        // the workspace itself, and nothing outside it.
        asker: Some(trust::inside(root)),
        launch: Some(server::SandboxLaunch {
            repos_ready,
            launch_thread: sidecar::repo::launch_thread_from_env(|name| std::env::var(name).ok()),
        }),
    };
    server::run(options, async {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                match term.as_mut() {
                    Some(term) => { term.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    })
    .await
}

/// `sm mobile [--hub <url>]`: a QR code for the phone, which opens the hub's mobile web page (and
/// installs the app once it ships). The hub is the stored login's, unless `--hub` names one.
/// `sm ui`: the nsh app (ui/) in this terminal, or with `--target` another nsh host.
async fn run_ui(args: &[String]) -> Result<()> {
    use runner::{ui_app, uiconfig};
    match args.first().map(String::as_str) {
        Some("help" | "--help" | "-h") => {
            println!("{}", uiconfig::cli::USAGE);
            return Ok(());
        }
        Some(word) if uiconfig::cli::is_subcommand(word) => {
            let parsed = uiconfig::cli::parse(args).map_err(|e| anyhow!(e))?;
            let stores = uiconfig::cli::Stores::from_env()?;
            let mut out = std::io::stdout();
            return uiconfig::cli::run(parsed, &stores, &mut out).await;
        }
        _ => {}
    }
    let parsed = ui_app::parse(args).map_err(|e| anyhow!(e))?;
    let hub = match parsed.hub {
        Some(url) => Some(normalize_hub(&url).map_err(|e| anyhow!("--hub: {e}"))?),
        None => CredentialStore::from_env()?.load()?.map(|login| login.hub),
    };
    let exe = std::env::current_exe().ok();
    let dir = ui_app::ui_dir(
        std::env::var_os("SM_UI_DIR").map(PathBuf::from),
        exe.as_deref(),
        &ui_app::built_from(),
    )
    .ok_or_else(|| {
        anyhow!("sm ui: the app is not installed (set SM_UI_DIR to a checkout's ui/)")
    })?;
    let nsh = std::env::var_os("SM_NSH").unwrap_or_else(|| "nsh".into());
    let mut command = std::process::Command::new(&nsh);
    command.args(ui_app::nsh_args(&dir, &parsed.target));
    if let Some(hub) = hub {
        command.env("SM_HUB", hub);
    }
    if let Ok(folder) = uiconfig::resolve() {
        if let Some(hint) = folder.hint() {
            eprintln!("{hint}");
        }
        command.env(uiconfig::CONFIG_DIR_ENV, folder.path);
    }
    if parsed.safe {
        command.env(uiconfig::SAFE_ENV, "1");
    }
    let status = command.status().map_err(|e| {
        anyhow!(
            "sm ui: could not run {} ({e}); install nsh from https://nsh.dev",
            PathBuf::from(&nsh).display()
        )
    })?;
    std::process::exit(status.code().unwrap_or(1));
}

fn run_mobile(args: &[String]) -> Result<()> {
    let hub = match args {
        [] => CredentialStore::from_env()?
            .load()?
            .map(|login| login.hub)
            .ok_or_else(|| anyhow!("not logged in: run `sm login --hub <url>`"))?,
        [flag, url] if flag == "--hub" => url.clone(),
        _ => bail!("{MOBILE_USAGE}"),
    };
    print!("{}", qr::block(&qr::mobile_url(&hub)?));
    Ok(())
}

/// `sm trust <dir>` / `sm untrust <dir>`: stores or forgets a trusted directory of this machine.
fn run_trust(args: &[String], trusting: bool) -> Result<()> {
    let [dir] = args else {
        bail!("{TRUST_USAGE}");
    };
    let state = state_dir()?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let store = TrustStore::new(&state, &home);
    let audit = Audit::new(&state);
    let dir = PathBuf::from(dir);
    if trusting {
        let trusted = trust::grant(&store, &audit, &dir, "sm trust")
            .with_context(|| format!("trust {}", dir.display()))?;
        println!("trusted {}", trusted.display());
    } else if trust::revoke(&store, &audit, &dir, "sm untrust")
        .with_context(|| format!("untrust {}", dir.display()))?
    {
        println!("untrusted {}", dir.display());
    } else {
        println!("{} was not trusted", dir.display());
    }
    Ok(())
}

/// `sm relay add|remove|list`: the private agents on this machine's network that the hub may
/// reach through it (M2B-018). A running `sm rc` reads the list when it connects.
fn run_relay(args: &[String]) -> Result<()> {
    let state = state_dir()?;
    let audit = Audit::new(&state);
    match args {
        [verb] if verb == "list" => {
            let urls = runner::relay::load(&state);
            if urls.is_empty() {
                println!("no agents are relayed; add one with `sm relay add <url>`");
            }
            for url in urls {
                println!("{url}");
            }
        }
        [verb, url] if verb == "add" => {
            let url = runner::relay::add(&state, &audit, url, "sm relay add")?;
            println!("relaying {url} (and the paths under it); restart `sm rc` to share it");
        }
        [verb, url] if verb == "remove" => {
            if runner::relay::remove(&state, &audit, url, "sm relay remove")? {
                println!("stopped relaying {url}; restart `sm rc` to share the change");
            } else {
                println!("{url} was not relayed");
            }
        }
        _ => bail!("{RELAY_USAGE}"),
    }
    Ok(())
}

/// `sm rc close <thread id>`: asks the `sm rc` running on this machine to end the session of an
/// idle thread (the thread stays; its next prompt starts the session again).
async fn run_close(args: &[String]) -> Result<()> {
    let [thread_id] = args else {
        bail!("{CLOSE_USAGE}");
    };
    server::close_session(&state_dir()?, thread_id).await?;
    println!("closed {thread_id}");
    Ok(())
}

/// Where the sidecar keeps its state: `SM_STATE_DIR`, else `$XDG_STATE_HOME/sm`, else
/// `~/.local/state/sm`.
fn setup_report() -> runner::setup::Report {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    runner::setup::Report::collect(&std::env::var_os("PATH").unwrap_or_default(), &home)
}

/// `sm doctor`: which harnesses this machine has, and what `sm setup` would do next.
fn run_doctor(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        bail!("{DOCTOR_USAGE}");
    }
    print!("{}", setup_report().render());
    Ok(())
}

/// `sm setup [provider]`: says how to install what is missing for omp, or hands the terminal to
/// `omp login` so the user signs in to their model providers. `sm` installs nothing itself.
fn run_setup(args: &[String]) -> Result<()> {
    use runner::setup::{Step, login_args};
    let provider = match args {
        [] => None,
        [p] if !p.starts_with('-') => Some(p.as_str()),
        _ => bail!("{SETUP_USAGE}"),
    };
    match setup_report().next_step() {
        Step::Login(omp) => {
            let status = std::process::Command::new(&omp)
                .args(login_args(provider))
                .status()
                .with_context(|| format!("starting {}", omp.display()))?;
            if !status.success() {
                bail!("omp login exited with {status}");
            }
            println!("signed in; `sm` now starts omp by default");
            Ok(())
        }
        step => {
            println!("{}", step.describe());
            Ok(())
        }
    }
}

fn state_dir() -> Result<PathBuf> {
    let non_empty = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(dir) = non_empty("SM_STATE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = non_empty("XDG_STATE_HOME") {
        return Ok(PathBuf::from(dir).join("sm"));
    }
    let home = non_empty("HOME").ok_or_else(|| anyhow!("no home directory: set SM_STATE_DIR"))?;
    Ok(PathBuf::from(home).join(".local/state/sm"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "runner");
    }
}
