//! `cli spike sandbox-smoke --env preview [--runs N] [--instance T]` (M0-009): drives real
//! sandboxes through the deployed Workspace Durable Object (workers/workspace, `--env preview`)
//! and prints JSON timings.
//!
//! It never runs under `wrangler dev`: the Worker URL comes from `SM_SPIKE_URL` (the preview
//! Worker's origin) and its bearer token from `SM_SPIKE_TOKEN` (the Worker's `HTTP_TOKEN`
//! secret). .github/workflows/sandbox-spike.yml deploys the preview Worker, sets a fresh token,
//! runs this, and deletes the Worker afterwards. The token is never printed.
//!
//! Each run uses a new workspace `sm-spike-<rand>`:
//!
//! Every start uses `mode: "idle"` (`sleep infinity` instead of the runner): the image's CMD,
//! `sm --host sandbox`, exits without a hub URL and machine credential (M1A-016), and this spike
//! measures the container, not the runner.
//!
//! 1. **cold start**: `start` the `workspace` image, then `exec uname -a` until it answers; the
//!    time from the start call to the first answer.
//! 2. **exec latency**: three `exec true` calls.
//! 3. **file**: writes a file with `sh -c`, reads it back with `cat`, and checks the contents.
//! 4. **stop**, then **wake**: `start` again and `exec uname -a` until it answers.
//! 5. **stop** always, even after a failure.
//!
//! The summary has p50/p95 over the runs for cold start, wake and exec.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const USAGE: &str = "usage: cli spike sandbox-smoke --env preview [--runs N] [--instance <type>] | cli spike sandbox-fork --env preview [--size-mb N] [--instance <type>] | cli spike sandbox-lifecycle --env preview [--sleep-after-s N] [--instance <type>]";
pub(crate) const INSTANCES: [&str; 6] = [
    "lite",
    "basic",
    "standard-1",
    "standard-2",
    "standard-3",
    "standard-4",
];
/// How long a start or wake may take before the run fails.
pub(crate) const READY_TIMEOUT: Duration = Duration::from_secs(300);

pub async fn run(args: &[&str]) -> Result<()> {
    match args {
        ["sandbox-smoke", rest @ ..] => {
            let opts = Opts::parse(rest)?;
            let url = std::env::var("SM_SPIKE_URL")
                .context("SM_SPIKE_URL is not set (the preview Worker's origin)")?;
            let token = std::env::var("SM_SPIKE_TOKEN").context("SM_SPIKE_TOKEN is not set")?;
            let report = sandbox_smoke(&url, &token, &opts).await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            let failed = report["runs"]
                .as_array()
                .is_none_or(|r| r.iter().any(|r| r.get("error").is_some()));
            ensure!(!failed, "at least one run failed (see \"error\" above)");
            Ok(())
        }
        ["sandbox-fork", rest @ ..] => crate::spike_fork::run(rest).await,
        ["sandbox-lifecycle", rest @ ..] => crate::spike_lifecycle::run(rest).await,
        _ => bail!("{USAGE}"),
    }
}

/// `SM_SPIKE_URL` and `SM_SPIKE_TOKEN`, as the workflow sets them.
pub(crate) fn client_from_env(timeout: Duration) -> Result<Client> {
    let url = std::env::var("SM_SPIKE_URL")
        .context("SM_SPIKE_URL is not set (the preview Worker's origin)")?;
    let token = std::env::var("SM_SPIKE_TOKEN").context("SM_SPIKE_TOKEN is not set")?;
    Ok(Client {
        http: reqwest::Client::builder().timeout(timeout).build()?,
        base: url.trim_end_matches('/').to_string(),
        token,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Opts {
    runs: usize,
    instance: String,
}

impl Opts {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut env = None;
        let mut runs = 5;
        let mut instance = "standard-2".to_string();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match *a {
                "--env" => env = Some(*it.next().context(USAGE)?),
                "--runs" => {
                    runs = it
                        .next()
                        .context(USAGE)?
                        .parse()
                        .context("--runs takes a number")?
                }
                "--instance" => instance = it.next().context(USAGE)?.to_string(),
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(
            env == Some("preview"),
            "only `--env preview` is supported\n{USAGE}"
        );
        ensure!((1..=20).contains(&runs), "--runs must be 1..=20");
        ensure!(
            INSTANCES.contains(&instance.as_str()),
            "unknown instance type {instance:?}"
        );
        Ok(Self { runs, instance })
    }
}

pub(crate) struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Client {
    /// `POST /w/<id>/rpc/<method>`; returns the `value` of an ok result, or the error as text.
    pub(crate) async fn rpc(
        &self,
        id: &str,
        method: &str,
        body: Value,
    ) -> Result<std::result::Result<Value, String>> {
        let url = format!("{}/w/{id}/rpc/{method}", self.base);
        let res = self
            .http
            .post(&url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST /w/{id}/rpc/{method}"))?;
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => {
                return Ok(Err(format!(
                    "HTTP {status}: {}",
                    text.chars().take(200).collect::<String>()
                )));
            }
        };
        if v["ok"] == json!(true) {
            Ok(Ok(v["value"].clone()))
        } else {
            Ok(Err(format!(
                "HTTP {status}: {} {}",
                v["error"]["code"], v["error"]["message"]
            )))
        }
    }

    pub(crate) async fn must(&self, id: &str, method: &str, body: Value) -> Result<Value> {
        self.rpc(id, method, body)
            .await?
            .map_err(|e| anyhow::anyhow!("{method}: {e}"))
    }

    pub(crate) async fn exec(
        &self,
        id: &str,
        cmd: &[&str],
    ) -> Result<std::result::Result<Value, String>> {
        self.rpc(id, "exec", json!({ "cmd": cmd })).await
    }

    /// Starts the workspace and waits until `uname -a` answers; returns (ms, uname output).
    async fn start_ready(&self, id: &str, instance: &str) -> Result<(u128, String)> {
        self.start_image_ready(id, "workspace", instance).await
    }

    /// Starts `image` in idle mode and waits until `uname -a` answers; returns (ms, uname).
    pub(crate) async fn start_image_ready(
        &self,
        id: &str,
        image: &str,
        instance: &str,
    ) -> Result<(u128, String)> {
        let t0 = Instant::now();
        self.must(
            id,
            "start",
            json!({ "image": image, "instance": instance, "mode": "idle" }),
        )
        .await?;
        self.wait_ready(id, t0).await
    }

    /// Polls `uname -a` until it answers; returns (ms since `t0`, uname).
    pub(crate) async fn wait_ready(&self, id: &str, t0: Instant) -> Result<(u128, String)> {
        let mut last = String::new();
        while t0.elapsed() < READY_TIMEOUT {
            match self.exec(id, &["uname", "-a"]).await? {
                Ok(v) if v["exitCode"] == json!(0) => {
                    return Ok((
                        t0.elapsed().as_millis(),
                        v["stdout"].as_str().unwrap_or("").trim().to_string(),
                    ));
                }
                Ok(v) => last = format!("exit {}: {}", v["exitCode"], v["stderr"]),
                Err(e) => last = e,
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        bail!(
            "not ready after {}s (last: {last})",
            READY_TIMEOUT.as_secs()
        )
    }
}

pub(crate) fn spike_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mix = nanos ^ (u128::from(std::process::id()) << 64);
    format!("sm-spike-{:010x}", mix & 0xff_ffff_ffff)
}

async fn one_run(c: &Client, id: &str, instance: &str) -> Result<Value> {
    let (cold_ms, uname) = c.start_ready(id, instance).await.context("cold start")?;

    let mut exec_ms = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        let v = c
            .exec(id, &["true"])
            .await?
            .map_err(|e| anyhow::anyhow!("exec true: {e}"))?;
        ensure!(
            v["exitCode"] == json!(0),
            "exec true exited {}",
            v["exitCode"]
        );
        exec_ms.push(t.elapsed().as_millis());
    }

    let marker = format!("hello from {id}");
    let w = c
        .exec(
            id,
            &[
                "sh",
                "-c",
                &format!("printf '%s' '{marker}' > /tmp/sm-spike.txt"),
            ],
        )
        .await?
        .map_err(|e| anyhow::anyhow!("write: {e}"))?;
    ensure!(
        w["exitCode"] == json!(0),
        "write exited {}: {}",
        w["exitCode"],
        w["stderr"]
    );
    let r = c
        .exec(id, &["cat", "/tmp/sm-spike.txt"])
        .await?
        .map_err(|e| anyhow::anyhow!("read: {e}"))?;
    ensure!(
        r["stdout"].as_str() == Some(marker.as_str()),
        "read back {:?}, wrote {marker:?}",
        r["stdout"]
    );

    let t = Instant::now();
    let s = c.must(id, "stop", json!({})).await.context("stop")?;
    ensure!(
        s["wasRunning"] == json!(true),
        "stop: the workspace was not running"
    );
    let stop_ms = t.elapsed().as_millis();

    let (wake_ms, _) = c
        .start_ready(id, instance)
        .await
        .context("wake after stop")?;

    Ok(json!({
        "cold_start_ms": cold_ms,
        "exec_ms": exec_ms,
        "stop_ms": stop_ms,
        "wake_ms": wake_ms,
        "file_roundtrip": "ok",
        "uname": uname,
    }))
}

async fn sandbox_smoke(url: &str, token: &str, opts: &Opts) -> Result<Value> {
    let c = Client {
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()?,
        base: url.trim_end_matches('/').to_string(),
        token: token.to_string(),
    };
    let mut runs = Vec::new();
    for _ in 0..opts.runs {
        let id = spike_id();
        let mut row = match one_run(&c, &id, &opts.instance).await {
            Ok(v) => v,
            Err(e) => json!({ "error": format!("{e:#}") }),
        };
        // Always stop, whatever happened above.
        let cleanup = match c.rpc(&id, "stop", json!({})).await {
            Ok(Ok(_)) => "stopped".to_string(),
            Ok(Err(e)) => format!("stop failed: {e}"),
            Err(e) => format!("stop failed: {e:#}"),
        };
        row["id"] = json!(id);
        row["cleanup"] = json!(cleanup);
        runs.push(row);
    }
    Ok(json!({
        "env": "preview",
        "instance": opts.instance,
        "image": "workspace",
        "mode": "idle",
        "runs": runs,
        "summary": summary(&runs),
    }))
}

/// p50/p95 (nearest rank) of each timing over the runs that finished.
fn summary(runs: &[Value]) -> Value {
    let col = |f: &dyn Fn(&Value) -> Vec<u128>| -> Value {
        let mut xs: Vec<u128> = runs
            .iter()
            .filter(|r| r.get("error").is_none())
            .flat_map(f)
            .collect();
        if xs.is_empty() {
            return Value::Null;
        }
        xs.sort_unstable();
        json!({ "n": xs.len(), "p50": pct(&xs, 50), "p95": pct(&xs, 95), "max": xs[xs.len() - 1] })
    };
    let one = |k: &'static str| {
        move |r: &Value| {
            r[k].as_u64()
                .map(u128::from)
                .into_iter()
                .collect::<Vec<_>>()
        }
    };
    json!({
        "cold_start_ms": col(&one("cold_start_ms")),
        "wake_ms": col(&one("wake_ms")),
        "stop_ms": col(&one("stop_ms")),
        "exec_ms": col(&|r: &Value| {
            r["exec_ms"].as_array().map(|a| a.iter().filter_map(Value::as_u64).map(u128::from).collect()).unwrap_or_default()
        }),
        "failed_runs": runs.iter().filter(|r| r.get("error").is_some()).count(),
    })
}

/// Nearest-rank percentile of a sorted, non-empty slice.
fn pct(sorted: &[u128], p: usize) -> u128 {
    let rank = (p * sorted.len()).div_ceil(100).max(1);
    sorted[rank - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        assert_eq!(
            Opts::parse(&["--env", "preview"]).unwrap(),
            Opts {
                runs: 5,
                instance: "standard-2".into()
            }
        );
        assert_eq!(
            Opts::parse(&["--env", "preview", "--runs", "2", "--instance", "basic"]).unwrap(),
            Opts {
                runs: 2,
                instance: "basic".into()
            }
        );
        assert!(Opts::parse(&[]).is_err());
        assert!(Opts::parse(&["--env", "production"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--runs", "0"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--instance", "huge"]).is_err());
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        assert_eq!(pct(&[7], 50), 7);
        assert_eq!(pct(&[1, 2, 3, 4, 5], 50), 3);
        assert_eq!(pct(&[1, 2, 3, 4, 5], 95), 5);
        assert_eq!(pct(&[10, 20], 50), 10);
    }

    #[test]
    fn summary_skips_failed_runs() {
        let runs = vec![
            json!({ "cold_start_ms": 900, "wake_ms": 300, "stop_ms": 50, "exec_ms": [10, 20, 30] }),
            json!({ "error": "cold start: boom" }),
        ];
        let s = summary(&runs);
        assert_eq!(s["cold_start_ms"]["p50"], json!(900));
        assert_eq!(s["exec_ms"]["n"], json!(3));
        assert_eq!(s["failed_runs"], json!(1));
    }

    #[test]
    fn spike_ids_are_valid_workspace_names() {
        let id = spike_id();
        assert!(id.starts_with("sm-spike-") && id.len() == 19, "{id}");
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }
}
