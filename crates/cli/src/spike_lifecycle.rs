//! `cli spike sandbox-lifecycle --env preview [--sleep-after-s N] [--instance T]` (M0-011):
//! idle sleep and wake on a real sandbox, through the deployed preview Worker (same
//! `SM_SPIKE_URL` / `SM_SPIKE_TOKEN` as `sandbox-smoke`). Prints JSON.
//!
//! 1. **start** the `workspace` image (idle mode) with `sleepAfterMs`, and write a small tree
//!    into /workspace as the `harness` user plus a file in the runner's state dir; hash both.
//! 2. **keep-alive**: `touch` the workspace every third of the sleep time for 1.5 sleep times
//!    (what the hub's Machine DO does while a runner works); it must stay running.
//! 3. **idle**: stop touching and poll `status` (which is not activity) until it says
//!    `asleep`; the time from the last touch, and the DO's sleep log (backup per dir, stop).
//! 4. **wake** (idle mode): the time of the `wake` call and until `uname` answers, then the
//!    hashes again: the tree and the state file must come back.
//! 5. Always: `stop`, which after a wake also deletes the sleep backups.
//!
//! The run fails when the workspace sleeps while touched, never sleeps, or wakes without its
//! files.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::spike::{Client, INSTANCES, client_from_env, spike_id};
use crate::spike_fork::{hash_script, ms, sh, write_script};

const USAGE: &str =
    "usage: cli spike sandbox-lifecycle --env preview [--sleep-after-s N] [--instance <type>]";
/// A sleep backs up and a wake restores; each call may take a while.
const HTTP_TIMEOUT: Duration = Duration::from_secs(600);
const WORKSPACE: &str = "/workspace/spike";
const STATE_FILE: &str = "/home/runner/.sm/spike-state";
/// How long past the sleep time the workspace may take to fall asleep (the alarm, two backups
/// and a stop).
const SLEEP_GRACE: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Opts {
    sleep_after_s: u64,
    instance: String,
}

impl Opts {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut env = None;
        let mut sleep_after_s = 30;
        let mut instance = "standard-2".to_string();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match *a {
                "--env" => env = Some(*it.next().context(USAGE)?),
                "--sleep-after-s" => {
                    sleep_after_s = it
                        .next()
                        .context(USAGE)?
                        .parse()
                        .context("--sleep-after-s takes a number")?
                }
                "--instance" => instance = it.next().context(USAGE)?.to_string(),
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(
            env == Some("preview"),
            "only `--env preview` is supported\n{USAGE}"
        );
        ensure!(
            (10..=600).contains(&sleep_after_s),
            "--sleep-after-s must be 10..=600"
        );
        ensure!(
            INSTANCES.contains(&instance.as_str()),
            "unknown instance type {instance:?}"
        );
        Ok(Self {
            sleep_after_s,
            instance,
        })
    }

    fn sleep_after(&self) -> Duration {
        Duration::from_secs(self.sleep_after_s)
    }
}

pub async fn run(args: &[&str]) -> Result<()> {
    let opts = Opts::parse(args)?;
    let c = client_from_env(HTTP_TIMEOUT)?;
    let report = sandbox_lifecycle(&c, &opts).await;
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(
        report["ok"] == json!(true),
        "the lifecycle spike failed (see \"error\" above)"
    );
    Ok(())
}

/// The hash of the tree and the state file together.
fn state_hash_script() -> String {
    format!(
        "{{ {tree}; sha256sum '{STATE_FILE}' | cut -d' ' -f1; }} | sha256sum | cut -d' ' -f1",
        tree = hash_script(WORKSPACE)
    )
}

async fn sandbox_lifecycle(c: &Client, opts: &Opts) -> Value {
    let id = spike_id();
    let mut report = json!({
        "spike": "sandbox-lifecycle",
        "instance": opts.instance,
        "sleep_after_ms": opts.sleep_after().as_millis(),
    });
    let result = steps(c, opts, &id, &mut report).await;
    let stop = c.rpc(&id, "stop", json!({})).await;
    report["cleanup"] = match stop {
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
    report
}

async fn status(c: &Client, id: &str) -> Result<Value> {
    c.must(id, "status", json!({})).await
}

async fn steps(c: &Client, opts: &Opts, id: &str, report: &mut Value) -> Result<()> {
    // 1. Start with a sleep time and write the state.
    let t0 = Instant::now();
    c.must(
        id,
        "start",
        json!({
            "image": "workspace",
            "instance": opts.instance,
            "mode": "idle",
            "sleepAfterMs": opts.sleep_after().as_millis(),
        }),
    )
    .await
    .context("start")?;
    let (cold_ms, _) = c.wait_ready(id, t0).await.context("cold start")?;
    report["cold_start_ms"] = json!(cold_ms);
    let write = write_script(WORKSPACE, 8);
    let quoted = write.replace('\'', "'\\''");
    match sh(c, id, &format!("sudo -n -u harness sh -c '{quoted}'")).await {
        Ok(_) => report["tree_owner"] = json!("harness"),
        Err(e) => {
            report["sudo_harness"] = json!(format!("{e:#}"));
            sh(c, id, &write).await.context("write the tree")?;
            report["tree_owner"] = json!("runner");
        }
    }
    sh(c, id, &format!("date +%s%N > '{STATE_FILE}'"))
        .await
        .context("write the state file")?;
    let want = sh(c, id, &state_hash_script())
        .await
        .context("hash before sleep")?;

    // 2. Keep it awake with touches.
    let every = opts.sleep_after() / 3;
    let until = Instant::now() + opts.sleep_after() * 3 / 2;
    let mut touches = 0;
    while Instant::now() < until {
        tokio::time::sleep(every).await;
        c.must(id, "touch", json!({})).await.context("touch")?;
        touches += 1;
        let st = status(c, id).await?;
        ensure!(
            st["state"] == json!("running"),
            "the workspace slept while touched (after {touches} touches): {st}"
        );
    }
    report["keep_alive"] = json!({ "touches": touches, "stayed_running": true });

    // 3. Idle until asleep. Polling status is not activity.
    let last_touch = Instant::now();
    let deadline = opts.sleep_after() + SLEEP_GRACE;
    let asleep = loop {
        let st = status(c, id).await?;
        if st["asleep"] == json!(true) {
            break st;
        }
        if last_touch.elapsed() > deadline {
            report["last_status"] = st;
            bail!("not asleep {}s after the last touch", deadline.as_secs());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    report["idle_to_asleep_ms"] = json!(ms(last_touch));
    report["sleep_log"] = asleep["sleepLog"].clone();

    // 4. Wake and check the state came back.
    let t0 = Instant::now();
    let woke = c
        .must(id, "wake", json!({ "mode": "idle" }))
        .await
        .context("wake")?;
    let call_ms = ms(t0);
    let (ready_ms, _) = c.wait_ready(id, t0).await.context("ready after wake")?;
    report["wake"] = json!({
        "call_ms": call_ms,
        "to_ready_ms": ready_ms,
        "restored": woke["restored"],
        "do_wake_ms": woke["wakeMs"],
    });
    let got = sh(c, id, &state_hash_script())
        .await
        .context("hash after wake")?;
    report["restored_same"] = json!(got == want);
    ensure!(got == want, "the files after the wake differ from before");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        let o = Opts::parse(&["--env", "preview"]).unwrap();
        assert_eq!(o.sleep_after_s, 30);
        assert_eq!(o.instance, "standard-2");
        let o = Opts::parse(&[
            "--env",
            "preview",
            "--sleep-after-s",
            "60",
            "--instance",
            "lite",
        ])
        .unwrap();
        assert_eq!(o.sleep_after(), Duration::from_secs(60));
        assert!(Opts::parse(&["--env", "production"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--sleep-after-s", "5"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--instance", "huge"]).is_err());
    }

    #[test]
    fn the_state_hash_covers_the_tree_and_the_state_file() {
        let script = state_hash_script();
        assert!(script.contains("cd '/workspace/spike'"));
        assert!(script.contains(STATE_FILE));
    }
}
