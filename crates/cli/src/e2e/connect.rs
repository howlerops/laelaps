//! `cli e2e connect`: `sm connect` end to end (SPEC-008, docs/specs/connect.md) under
//! `wrangler dev --local`. A runner with `--allow-connect` keeps its tunnel up; the check then
//! runs commands on it through the hub's dev connect route, the same pipe `sm connect` uses:
//! output and exit codes come back, stdin goes through byte for byte (more than one flow-control
//! window of it), and a machine with no tunnel answers `machine_offline` with exit 255.

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use runner::login::{CredentialStore, Login};
use runner::server::{self, Options, PermissionMode};
use runner::tunnel::{ConnectTarget, Timing, run_connect};
use serde_json::Value;
use tokio::sync::oneshot;

use super::tracer::{self, TempDir, Wrangler};

const DEV_TOKEN: &str = "dev";
const CALLER: &str = "m_e2e_caller";
const WAIT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Entry point for `cli e2e connect`.
pub async fn run() -> Result<()> {
    let started = Instant::now();
    let hc = find_hc();
    if let Some(hc) = &hc
        && let Some(dir) = hc.parent()
    {
        // The pipes run `sh` with this process's PATH, and herdr looks for `herdr-core` on the
        // far side's PATH. SAFETY: set before the runner and wrangler start; nothing else here
        // reads the environment yet.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![dir.to_path_buf()];
        dirs.extend(std::env::split_paths(&path));
        unsafe { std::env::set_var("PATH", std::env::join_paths(dirs)?) };
    }
    let work = TempDir::create()?;
    let result = tokio::select! {
        result = connect(&work, hc.as_deref()) => result,
        () = tracer::interrupted() => Err(anyhow!("interrupted; stopping wrangler")),
    };
    match &result {
        Ok(()) => println!(
            "PASS e2e connect in {:.1}s",
            started.elapsed().as_secs_f64()
        ),
        Err(_) => eprintln!(
            "FAIL e2e connect after {:.1}s",
            started.elapsed().as_secs_f64()
        ),
    }
    result
}

async fn connect(work: &TempDir, hc: Option<&Path>) -> Result<()> {
    let hub_dir = tracer::hub_dir()?;
    tracer::build_hub(&hub_dir, work).await?;
    println!("== d1 migrations (local)");
    tracer::migrate(&hub_dir, work)?;
    let port = tracer::free_port()?;
    let base = format!("http://127.0.0.1:{port}");
    println!("== wrangler dev --local on port {port}");
    let wrangler = Wrangler::start(&hub_dir, port, work, &[])?;
    wrangler.wait_ready(&base).await?;
    let checked = exercise(&base, work, hc).await;
    let stopped = wrangler.stop();
    checked?;
    stopped?;
    println!("wrangler stopped");
    Ok(())
}

async fn exercise(base: &str, work: &TempDir, hc: Option<&Path>) -> Result<()> {
    println!("== machine and credential (dev routes)");
    let machine_id = tracer::create_machine(base).await?;
    let credential = mint_credential(base, &machine_id).await?;
    let root = &work.path;
    let state = root.join("state");
    let home = root.join("home");
    for dir in [&state, &home] {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let credentials = root.join("credential.json");
    CredentialStore::file_only(credentials.clone()).save(&Login {
        hub: base.to_owned(),
        machine_id: machine_id.clone(),
        credential,
    })?;
    let options = Options {
        credentials: CredentialStore::file_only(credentials),
        state_dir: state.clone(),
        cwd: home.clone(),
        home,
        path_env: std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin")),
        spawn: None,
        capacity: 4,
        permission_mode: PermissionMode::Default,
        name_prefix: "e2e".to_owned(),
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
        allow_connect: true,
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let runner = tokio::spawn(server::run(options, async {
        let _ = stop_rx.await;
    }));
    let mut checked = checks(base, &machine_id, &state).await;
    if checked.is_ok() {
        checked = match hc {
            Some(hc) => herdr(base, &machine_id, hc, root).await,
            None => {
                println!("== hc not found (PATH or SM_E2E_HC): skipping the Herdr stage");
                Ok(())
            }
        };
    }
    let _ = stop_tx.send(());
    let stopped = match tokio::time::timeout(STOP_TIMEOUT, runner).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => Err(anyhow!("runner task: {join}")),
        Err(_) => Err(anyhow!("runner did not stop")),
    };
    checked?;
    stopped
}

/// One `sm connect` run: (exit code, stdout, stderr).
async fn pipe(
    base: &str,
    target: &str,
    line: &str,
    stdin: Vec<u8>,
) -> Result<(i32, Vec<u8>, Vec<u8>)> {
    let target = ConnectTarget::dev(base, target, CALLER).map_err(|e| anyhow!(e))?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = tokio::time::timeout(
        WAIT,
        run_connect(&target, line, Cursor::new(stdin), &mut out, &mut err),
    )
    .await
    .context("sm connect went quiet")?;
    Ok((code, out, err))
}

async fn checks(base: &str, machine_id: &str, state: &Path) -> Result<()> {
    println!("== wait for the tunnel");
    let deadline = Instant::now() + WAIT;
    loop {
        let (code, out, err) = pipe(base, machine_id, "echo ready", Vec::new()).await?;
        if code == 0 && out == b"ready\n" {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "the runner never took a pipe: exit {code}, stderr {}",
            String::from_utf8_lossy(&err)
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    println!("== output, stderr and the exit code come back");
    let (code, out, err) = pipe(
        base,
        machine_id,
        "echo out; echo err >&2; exit 3",
        Vec::new(),
    )
    .await?;
    ensure!(code == 3, "exit code {code}");
    ensure!(
        out == b"out\n",
        "stdout {:?}",
        String::from_utf8_lossy(&out)
    );
    ensure!(
        err == b"err\n",
        "stderr {:?}",
        String::from_utf8_lossy(&err)
    );

    println!("== 2 MiB of every byte value through cat (several flow-control windows)");
    let bytes: Vec<u8> = (0..2 * 1024 * 1024).map(|i: u32| (i % 251) as u8).collect();
    let (code, out, err) = pipe(base, machine_id, "cat", bytes.clone()).await?;
    ensure!(
        code == 0,
        "cat exited {code}: {}",
        String::from_utf8_lossy(&err)
    );
    ensure!(
        out == bytes,
        "cat gave back {} bytes, not the same {}",
        out.len(),
        bytes.len()
    );

    println!("== the shape of herdr's install step: a script on stdin to sh -c");
    let (code, out, _) = pipe(
        base,
        machine_id,
        "sh -c 'read x; echo got:$x'",
        b"hello\n".to_vec(),
    )
    .await?;
    ensure!(
        code == 0 && out == b"got:hello\n",
        "exit {code}, {:?}",
        String::from_utf8_lossy(&out)
    );

    println!("== a machine with no tunnel answers machine_offline, exit 255");
    let (code, _, err) = pipe(base, "m_nobody_here", "true", Vec::new()).await?;
    ensure!(code == 255, "exit {code}");
    ensure!(
        String::from_utf8_lossy(&err).contains("sm connect:"),
        "stderr {:?}",
        String::from_utf8_lossy(&err)
    );

    println!("== the runner's audit log has the pipes");
    let log = fs::read_to_string(state.join("audit.jsonl")).context("read audit.jsonl")?;
    ensure!(
        log.contains("connect_open") && log.contains(CALLER),
        "audit log: {log}"
    );
    ensure!(log.contains("connect_exit"), "audit log: {log}");
    Ok(())
}

/// `hc`, from `SM_E2E_HC` or `PATH`. A `herdr-core` binary works too: it is the same program.
fn find_hc() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SM_E2E_HC") {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| [dir.join("hc"), dir.join("herdr-core")])
        .find(|candidate| candidate.is_file())
}

/// The Herdr stage: the runner becomes a Herdr machine reached with `--via`, the way
/// `hc machine add --name box --via "sm connect box"` reaches a real one (M7-008).
async fn herdr(base: &str, machine_id: &str, hc: &Path, root: &Path) -> Result<()> {
    println!("== Herdr: hc machine add --via sm connect, then hc exec and hc ls on it");
    // `connect-via` runs a copy of this binary: a rebuild of `cli` elsewhere replaces the file.
    let exe = root.join("cli-connect-via");
    let source = if Path::new("/proc/self/exe").exists() {
        PathBuf::from("/proc/self/exe")
    } else {
        std::env::current_exe().context("current exe")?
    };
    fs::copy(source, &exe).context("copy the cli binary")?;
    let via = format!("{} e2e connect-via {base} {machine_id}", exe.display());
    let hc_home = root.join("hc-home");
    fs::create_dir_all(&hc_home)?;
    let run = async |args: &[&str]| -> Result<String> {
        let output = tokio::time::timeout(
            WAIT,
            tokio::process::Command::new(hc)
                .args(args)
                .env("HOME", &hc_home)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .with_context(|| format!("hc {args:?} went quiet"))?
        .with_context(|| format!("run hc {args:?}"))?;
        ensure!(
            output.status.success(),
            "hc {args:?} exited {}: {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    run(&["machine", "add", "--name", "smbox", "--via", &via]).await?;
    let said = run(&["exec", "--on", "smbox", "echo via-sm-connect"]).await?;
    let listed = run(&["ls", "--json"]).await?;
    ensure!(said.contains("via-sm-connect"), "hc exec said {said:?}");
    println!("hc ls: {}", listed.trim());
    Ok(())
}

/// `cli e2e connect-via <hub> <machine> <line>`: what `sm connect <machine> <line>` does, but
/// through the dev route, so `hc machine add --via` can use it against `wrangler dev`.
pub async fn via(base: &str, target: &str, line: &str) -> Result<()> {
    let target = ConnectTarget::dev(base, target, CALLER).map_err(|e| anyhow!(e))?;
    let code = run_connect(
        &target,
        line,
        tokio::io::stdin(),
        tokio::io::stdout(),
        tokio::io::stderr(),
    )
    .await;
    std::process::exit(code)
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
    answer
        .get("credential")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("no credential in {answer}"))
}
