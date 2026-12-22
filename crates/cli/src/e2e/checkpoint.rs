//! `cli e2e checkpoint --env preview [--instance T] [--dry-run]` (M1A-012): per-turn
//! checkpoints and a restore on a real sandbox, through the deployed preview Worker (the same
//! `SM_SPIKE_URL` / `SM_SPIKE_TOKEN` as `cli spike sandbox-lifecycle`). Prints JSON.
//!
//! It makes the Workspace DO calls the hub makes for a sandbox runner (`hub::checkpoints`), with
//! the file changes of two agent turns in between:
//!
//! 1. **start** the `workspace` image (idle mode) and, as the `harness` user, make
//!    `/workspace/api` a git repo with a small tree (turn 1's work); hash `/workspace`.
//! 2. **turn 1**: `backup {dir: "/workspace", name: "task:e2e turn:1"}`.
//! 3. **turn 2**: change a file, add one, delete one; hash again (it must differ); `backup`
//!    with `turn:2`.
//! 4. **restore** turn 1's handle into the running sandbox (`restoreBackup`, dir `/workspace`)
//!    and check the tree hash is turn 1's again; then the re-sync: write the restore marker the
//!    way the hub does and read it back.
//! 5. **prune**: `deleteBackup` both handles (what the hub does past K = 20); restoring a
//!    deleted one must fail.
//! 6. Always: `stop`.
//!
//! `--dry-run` prints the steps and scripts and calls nothing (no network, no container time).

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::spike::{Client, INSTANCES, client_from_env, spike_id};
use crate::spike_fork::{ms, sh};

const USAGE: &str = "usage: cli e2e checkpoint --env preview [--instance <type>] [--dry-run]";
/// A backup or a restore may take a while.
const HTTP_TIMEOUT: Duration = Duration::from_secs(600);
const WORKSPACE: &str = "/workspace";
const REPO: &str = "/workspace/api";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Opts {
    instance: String,
    dry_run: bool,
}

impl Opts {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut env = None;
        let mut instance = "standard-2".to_owned();
        let mut dry_run = false;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match *a {
                "--env" => env = Some(*it.next().context(USAGE)?),
                "--instance" => instance = it.next().context(USAGE)?.to_string(),
                "--dry-run" => dry_run = true,
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(
            env == Some("preview"),
            "only `--env preview` is supported\n{USAGE}"
        );
        ensure!(
            INSTANCES.contains(&instance.as_str()),
            "unknown instance type {instance:?}"
        );
        Ok(Self { instance, dry_run })
    }
}

/// The turn label the runner sends (`sidecar::checkpoint::Settler`).
fn label(turn: u64) -> String {
    format!("task:e2e turn:{turn}")
}

/// Runs `script` as the harness user, who owns /workspace.
fn as_harness(script: &str) -> String {
    let quoted = script.replace('\'', "'\\''");
    format!("sudo -n -u harness sh -c '{quoted}'")
}

/// Turn 1's work: a git repo with three files, and a file outside it.
fn turn_one_script() -> String {
    format!(
        "set -e; mkdir -p '{REPO}/src'; cd '{REPO}'; git init -q; \
         printf 'one\\n' > a.txt; printf 'keep\\n' > c.txt; printf 'fn main() {{}}\\n' > src/main.rs; \
         git -c user.name=e2e -c user.email=e2e@sm.invalid add -A; \
         git -c user.name=e2e -c user.email=e2e@sm.invalid commit -q -m init; \
         printf 'notes\\n' > '{WORKSPACE}/notes.md'"
    )
}

/// Turn 2's work: a change, an added file and a deleted one.
fn turn_two_script() -> String {
    format!("set -e; cd '{REPO}'; printf 'two\\n' > a.txt; printf 'new\\n' > b.txt; rm c.txt")
}

/// A hash of every file under /workspace with its path (the repo's `.git` included).
fn tree_hash_script() -> String {
    format!(
        "cd '{WORKSPACE}' && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum \
         | sha256sum | cut -d' ' -f1"
    )
}

/// The marker the hub writes after a restore (`hub::checkpoints::restore`).
fn marker_script(checkpoint_id: &str, label: &str) -> Vec<String> {
    vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!(
            "printf '%s %s\\n' \"$1\" \"$2\" > {}",
            runner::checkpoint::sandbox::RESTORED_MARKER
        ),
        "sh".to_owned(),
        checkpoint_id.to_owned(),
        label.to_owned(),
    ]
}

/// What the run would do, for `--dry-run` and the unit test.
fn plan(opts: &Opts) -> Value {
    json!({
        "e2e": "checkpoint",
        "instance": opts.instance,
        "steps": [
            {"rpc": "start", "body": {"image": "workspace", "instance": opts.instance, "mode": "idle"}},
            {"exec": as_harness(&turn_one_script())},
            {"exec": tree_hash_script()},
            {"rpc": "backup", "body": {"dir": WORKSPACE, "name": label(1)}},
            {"exec": as_harness(&turn_two_script())},
            {"exec": tree_hash_script()},
            {"rpc": "backup", "body": {"dir": WORKSPACE, "name": label(2)}},
            {"rpc": "restoreBackup", "body": {"handle": "<turn 1>", "dir": WORKSPACE}},
            {"exec": tree_hash_script()},
            {"exec": marker_script("cp_e2e", &label(1))},
            {"rpc": "deleteBackup", "body": {"handle": "<turn 1>"}},
            {"rpc": "deleteBackup", "body": {"handle": "<turn 2>"}},
            {"rpc": "restoreBackup", "body": {"handle": "<turn 2>"}, "expect": "an error"},
            {"rpc": "stop"},
        ],
    })
}

pub async fn run(args: &[&str]) -> Result<()> {
    let opts = Opts::parse(args)?;
    if opts.dry_run {
        println!("{}", serde_json::to_string_pretty(&plan(&opts))?);
        return Ok(());
    }
    let c = client_from_env(HTTP_TIMEOUT)?;
    let id = spike_id();
    let mut report = json!({ "e2e": "checkpoint", "instance": opts.instance });
    let result = steps(&c, &opts, &id, &mut report).await;
    report["cleanup"] = match c.rpc(&id, "stop", json!({})).await {
        Ok(Ok(_)) => json!("stopped"),
        Ok(Err(e)) => json!(format!("stop: {e}")),
        Err(e) => json!(format!("stop: {e:#}")),
    };
    match result {
        Ok(()) => report["ok"] = json!(true),
        Err(e) => {
            report["ok"] = json!(false);
            report["error"] = json!(format!("{e:#}"));
        }
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(
        report["ok"] == json!(true),
        "the checkpoint e2e failed (see \"error\" above)"
    );
    Ok(())
}

async fn backup(c: &Client, id: &str, turn: u64, report: &mut Value) -> Result<Value> {
    let t = Instant::now();
    let done = c
        .must(
            id,
            "backup",
            json!({ "dir": WORKSPACE, "name": label(turn) }),
        )
        .await
        .with_context(|| format!("backup of turn {turn}"))?;
    report[format!("turn_{turn}")]["backup_ms"] = json!(ms(t));
    let handle = done["handle"].clone();
    ensure!(
        handle["dir"] == json!(WORKSPACE),
        "the backup is not of /workspace: {handle}"
    );
    Ok(handle)
}

async fn steps(c: &Client, opts: &Opts, id: &str, report: &mut Value) -> Result<()> {
    // 1. Start and do turn 1's work.
    let (cold_ms, _) = c
        .start_image_ready(id, "workspace", &opts.instance)
        .await
        .context("start")?;
    report["cold_start_ms"] = json!(cold_ms);
    sh(c, id, &as_harness(&turn_one_script()))
        .await
        .context("turn 1's work")?;
    let first = sh(c, id, &tree_hash_script())
        .await
        .context("hash turn 1")?;

    // 2. Turn 1's checkpoint.
    let one = backup(c, id, 1, report).await?;

    // 3. Turn 2's work and checkpoint.
    sh(c, id, &as_harness(&turn_two_script()))
        .await
        .context("turn 2's work")?;
    let second = sh(c, id, &tree_hash_script())
        .await
        .context("hash turn 2")?;
    ensure!(first != second, "turn 2 changed nothing");
    let two = backup(c, id, 2, report).await?;

    // 4. Restore turn 1 into the running sandbox; the tree is turn 1's again.
    let t = Instant::now();
    c.must(
        id,
        "restoreBackup",
        json!({ "handle": one, "dir": WORKSPACE }),
    )
    .await
    .context("restore turn 1")?;
    report["restore_ms"] = json!(ms(t));
    let restored = sh(c, id, &tree_hash_script())
        .await
        .context("hash after restore")?;
    report["restored_same"] = json!(restored == first);
    ensure!(
        restored == first,
        "the tree after the restore is not turn 1's"
    );
    let file = sh(
        c,
        id,
        &format!("cat '{REPO}/a.txt'; test ! -e '{REPO}/b.txt'; cat '{REPO}/c.txt'"),
    )
    .await
    .context("turn 1's files")?;
    ensure!(file == "one\nkeep", "turn 1's files are not back: {file:?}");

    // The re-sync marker, as the hub writes it.
    let cmd = marker_script("cp_e2e", &label(1));
    let cmd: Vec<&str> = cmd.iter().map(String::as_str).collect();
    let marked = c
        .exec(id, &cmd)
        .await?
        .map_err(|e| anyhow::anyhow!("marker: {e}"))?;
    ensure!(
        marked["exitCode"] == json!(0),
        "the marker was not written: {marked}"
    );
    let marker = sh(
        c,
        id,
        &format!("cat {}", runner::checkpoint::sandbox::RESTORED_MARKER),
    )
    .await
    .context("read the marker")?;
    ensure!(
        marker == format!("cp_e2e {}", label(1)),
        "marker: {marker:?}"
    );

    // 5. Prune: both backups deleted; a deleted one no longer restores.
    for handle in [&one, &two] {
        c.must(id, "deleteBackup", json!({ "handle": handle }))
            .await
            .context("deleteBackup")?;
    }
    let gone = c
        .rpc(
            id,
            "restoreBackup",
            json!({ "handle": two, "dir": WORKSPACE }),
        )
        .await?;
    report["deleted_restore"] = json!(format!("{gone:?}"));
    ensure!(gone.is_err(), "a deleted backup still restored");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        let o = Opts::parse(&["--env", "preview"]).unwrap();
        assert_eq!(o.instance, "standard-2");
        assert!(!o.dry_run);
        let o = Opts::parse(&["--env", "preview", "--instance", "lite", "--dry-run"]).unwrap();
        assert_eq!(o.instance, "lite");
        assert!(o.dry_run);
        assert!(Opts::parse(&["--env", "production"]).is_err());
        assert!(Opts::parse(&[]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--instance", "huge"]).is_err());
    }

    #[test]
    fn the_plan_makes_two_turns_restores_the_first_and_prunes() {
        let plan = plan(&Opts::parse(&["--env", "preview"]).unwrap());
        let rpcs: Vec<&str> = plan["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|step| step["rpc"].as_str())
            .collect();
        assert_eq!(
            rpcs,
            [
                "start",
                "backup",
                "backup",
                "restoreBackup",
                "deleteBackup",
                "deleteBackup",
                "restoreBackup",
                "stop"
            ]
        );
        assert_eq!(plan["steps"][3]["body"]["name"], "task:e2e turn:1");
        assert_eq!(plan["steps"][6]["body"]["name"], "task:e2e turn:2");
    }

    #[test]
    fn scripts_run_as_the_harness_and_pass_the_marker_as_arguments() {
        let script = as_harness(&turn_one_script());
        assert!(script.starts_with("sudo -n -u harness sh -c '"));
        assert!(turn_two_script().contains("rm c.txt"));
        let marker = marker_script("cp_1", "task:t turn:1");
        assert_eq!(marker[4], "cp_1");
        assert_eq!(marker[5], "task:t turn:1");
        assert!(marker[2].contains("/home/runner/.sm-restored"));
        assert!(
            !marker[2].contains("cp_1"),
            "the id is an argument, not script text"
        );
    }
}
