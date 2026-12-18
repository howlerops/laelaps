//! `cli spike sandbox-fork --env preview [--size-mb N] [--instance T]` (M0-010): backup,
//! restore, snapshots and an image bump on real sandboxes, through the deployed preview Worker
//! (same `SM_SPIKE_URL` / `SM_SPIKE_TOKEN` as `sandbox-smoke`). Prints JSON.
//!
//! 1. **A**: start the `workspace` image (idle), write `N` MiB of random data plus a small tree
//!    (a file, an executable script, a symlink) into /workspace as the `harness` user, and hash
//!    the tree.
//! 2. **backup** A's /workspace to R2 (DirectoryBackup): time and bytes.
//! 3. **restore** into a new sandbox **B** (same image) and compare the hash. If /workspace
//!    can't be replaced, it is recorded and the restore is tried into /tmp/sm-restore instead.
//! 4. **image bump**: the same restore into **C**, started from `workspace-next` (the same
//!    Dockerfile with another `IMAGE_REV`, so another digest).
//! 5. **snapshot** A (beta), then start a new sandbox **S** from it and compare the hash.
//! 6. Always: stop A, B, C and S, and delete the backup.
//!
//! Steps 4 and 5 are findings: their errors are recorded, not fatal. The run fails when the
//! data can't be written, backed up, or restored into B with the same hash.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::spike::{Client, INSTANCES, client_from_env, spike_id};

const USAGE: &str = "usage: cli spike sandbox-fork --env preview [--size-mb N] [--instance <type>]";
/// One backup or restore of a large tree may take minutes.
const HTTP_TIMEOUT: Duration = Duration::from_secs(900);
const WORKSPACE: &str = "/workspace";
const FALLBACK_DATA: &str = "/home/runner/spike-ws";
const FALLBACK_RESTORE: &str = "/tmp/sm-restore";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Opts {
    size_mb: u32,
    instance: String,
}

impl Opts {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut env = None;
        let mut size_mb = 1024;
        let mut instance = "standard-2".to_string();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match *a {
                "--env" => env = Some(*it.next().context(USAGE)?),
                "--size-mb" => {
                    size_mb = it
                        .next()
                        .context(USAGE)?
                        .parse()
                        .context("--size-mb takes a number")?
                }
                "--instance" => instance = it.next().context(USAGE)?.to_string(),
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(
            env == Some("preview"),
            "only `--env preview` is supported\n{USAGE}"
        );
        ensure!((1..=4096).contains(&size_mb), "--size-mb must be 1..=4096");
        ensure!(
            INSTANCES.contains(&instance.as_str()),
            "unknown instance type {instance:?}"
        );
        Ok(Self { size_mb, instance })
    }
}

pub async fn run(args: &[&str]) -> Result<()> {
    let opts = Opts::parse(args)?;
    let c = client_from_env(HTTP_TIMEOUT)?;
    let report = sandbox_fork(&c, &opts).await;
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(
        report["ok"] == json!(true),
        "the fork spike failed (see \"error\" above)"
    );
    Ok(())
}

/// Runs `sh -c script` and returns stdout, failing on a non-zero exit.
pub(crate) async fn sh(c: &Client, id: &str, script: &str) -> Result<String> {
    let v = c
        .exec(id, &["sh", "-c", script])
        .await?
        .map_err(|e| anyhow::anyhow!("exec: {e}"))?;
    ensure!(
        v["exitCode"] == json!(0),
        "exit {}: {}",
        v["exitCode"],
        v["stderr"].as_str().unwrap_or("").trim()
    );
    Ok(v["stdout"].as_str().unwrap_or("").trim().to_string())
}

/// A content hash of every regular file and symlink under `dir`, plus the script's mode.
pub(crate) fn hash_script(dir: &str) -> String {
    format!(
        "cd '{dir}' && {{ find . \\( -type f -o -type l \\) -print0 | LC_ALL=C sort -z \
         | xargs -0 sha256sum; readlink link; stat -c %a run.sh; }} | sha256sum | cut -d' ' -f1"
    )
}

pub(crate) fn write_script(dir: &str, size_mb: u32) -> String {
    format!(
        "set -e; mkdir -p '{dir}/src'; head -c {size_mb}M /dev/urandom > '{dir}/big.bin'; \
         printf 'fn main() {{}}\\n' > '{dir}/src/main.rs'; \
         printf '#!/bin/sh\\necho ok\\n' > '{dir}/run.sh'; chmod 0755 '{dir}/run.sh'; \
         ln -sf src/main.rs '{dir}/link'"
    )
}

pub(crate) fn ms(t: Instant) -> u128 {
    t.elapsed().as_millis()
}

/// Restores `handle` into a started sandbox: its own dir first, then the fallback.
async fn restore_into(c: &Client, id: &str, handle: &Value, want: &str) -> Value {
    let mut out = json!({});
    for dir in [
        handle["dir"].as_str().unwrap_or(WORKSPACE),
        FALLBACK_RESTORE,
    ] {
        let t = Instant::now();
        let key = if dir == FALLBACK_RESTORE {
            "fallback"
        } else {
            "own_dir"
        };
        match c
            .must(id, "restoreBackup", json!({ "handle": handle, "dir": dir }))
            .await
        {
            Ok(_) => {
                let restore_ms = ms(t);
                let got = sh(c, id, &hash_script(dir)).await;
                out[key] = match got {
                    Ok(h) => json!({ "dir": dir, "restore_ms": restore_ms, "hash_ok": h == want }),
                    Err(e) => {
                        json!({ "dir": dir, "restore_ms": restore_ms, "error": format!("hash: {e:#}") })
                    }
                };
                return out;
            }
            Err(e) => out[key] = json!({ "dir": dir, "error": format!("{e:#}") }),
        }
    }
    out
}

fn restored_ok(r: &Value) -> bool {
    ["own_dir", "fallback"]
        .iter()
        .any(|k| r[*k]["hash_ok"] == json!(true))
}

async fn sandbox_fork(c: &Client, opts: &Opts) -> Value {
    let (a, b, cc, s) = (spike_id(), spike_id(), spike_id(), spike_id());
    let mut report = json!({
        "env": "preview",
        "instance": opts.instance,
        "size_mb": opts.size_mb,
        "sandboxes": { "a": a, "b": b, "c": cc, "s": s },
    });
    let mut handle = Value::Null;
    let result = fork_steps(c, opts, [&a, &b, &cc, &s], &mut report, &mut handle).await;
    if let Err(e) = &result {
        report["error"] = json!(format!("{e:#}"));
    }

    // Always: stop every sandbox, delete the backup.
    let mut cleanup = json!({});
    for (k, id) in [("a", &a), ("b", &b), ("c", &cc), ("s", &s)] {
        cleanup[k] = match c.rpc(id, "stop", json!({})).await {
            Ok(Ok(_)) => json!("stopped"),
            Ok(Err(e)) => json!(format!("stop failed: {e}")),
            Err(e) => json!(format!("stop failed: {e:#}")),
        };
    }
    if !handle.is_null() {
        cleanup["backup"] = match c.rpc(&a, "deleteBackup", json!({ "handle": handle })).await {
            Ok(Ok(_)) => json!("deleted"),
            Ok(Err(e)) => json!(format!("delete failed: {e}")),
            Err(e) => json!(format!("delete failed: {e:#}")),
        };
    }
    report["cleanup"] = cleanup;
    report["ok"] = json!(result.is_ok());
    report
}

async fn fork_steps(
    c: &Client,
    opts: &Opts,
    [a, b, cc, s]: [&String; 4],
    report: &mut Value,
    handle: &mut Value,
) -> Result<()> {
    // 1. A: start and write the tree.
    let (cold_ms, _) = c
        .start_image_ready(a, "workspace", &opts.instance)
        .await
        .context("start A")?;
    report["a_cold_start_ms"] = json!(cold_ms);
    let as_harness = sh(c, a, "sudo -n -u harness true").await;
    let dir = if as_harness.is_ok() {
        WORKSPACE
    } else {
        FALLBACK_DATA
    };
    report["data_dir"] = json!(dir);
    if let Err(e) = as_harness {
        report["sudo_harness"] = json!(format!("{e:#}"));
    }
    let write = write_script(dir, opts.size_mb);
    let t = Instant::now();
    if dir == WORKSPACE {
        let quoted = write.replace('\'', "'\\''");
        sh(c, a, &format!("sudo -n -u harness sh -c '{quoted}'")).await
    } else {
        sh(c, a, &write).await
    }
    .context("write the tree")?;
    report["write_ms"] = json!(ms(t));
    let want = sh(c, a, &hash_script(dir)).await.context("hash on A")?;
    report["du"] = json!(sh(c, a, &format!("du -sh '{dir}' | cut -f1")).await.ok());

    // 2. Backup.
    let t = Instant::now();
    let bk = c
        .must(a, "backup", json!({ "dir": dir, "name": "sm-spike-fork" }))
        .await
        .context("backup A")?;
    *handle = bk["handle"].clone();
    report["backup"] = json!({
        "ms": ms(t),
        "bytes": handle["size"],
        "format": handle["format"],
    });

    // 3. Restore into B, same image.
    let (b_ms, _) = c
        .start_image_ready(b, "workspace", &opts.instance)
        .await
        .context("start B")?;
    let rb = restore_into(c, b, handle, &want).await;
    report["restore_b"] = json!({ "start_ms": b_ms, "restore": rb });
    ensure!(
        restored_ok(&report["restore_b"]["restore"]),
        "restore into B did not reproduce the tree"
    );

    // 4. Image bump: restore into C on workspace-next. A finding, not fatal.
    report["image_bump"] = match c
        .start_image_ready(cc, "workspace-next", &opts.instance)
        .await
    {
        Ok((c_ms, _)) => {
            let rc = restore_into(c, cc, handle, &want).await;
            let ok = restored_ok(&rc);
            json!({ "start_ms": c_ms, "restore": rc, "ok": ok })
        }
        Err(e) => json!({ "error": format!("start C on workspace-next: {e:#}"), "ok": false }),
    };

    // 5. Snapshot A (beta) and start S from it. A finding, not fatal.
    report["snapshot"] = snapshot_step(c, a, s, dir, &want).await;
    Ok(())
}

async fn snapshot_step(c: &Client, a: &str, s: &str, dir: &str, want: &str) -> Value {
    let t = Instant::now();
    let snap = match c
        .must(a, "snapshot", json!({ "name": "sm-spike-fork" }))
        .await
    {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("snapshot A: {e:#}"), "ok": false }),
    };
    let snap_ms = ms(t);
    let t = Instant::now();
    if let Err(e) = c
        .must(s, "restore", json!({ "id": snap["id"], "mode": "idle" }))
        .await
    {
        return json!({ "ms": snap_ms, "bytes": snap["size"], "error": format!("start S from it: {e:#}"), "ok": false });
    }
    let ready = c.wait_ready(s, t).await;
    let (resume_ms, hash) = match ready {
        Ok((r, _)) => (r, sh(c, s, &hash_script(dir)).await),
        Err(e) => {
            return json!({ "ms": snap_ms, "bytes": snap["size"], "error": format!("S not ready: {e:#}"), "ok": false });
        }
    };
    match hash {
        Ok(h) => json!({
            "ms": snap_ms,
            "bytes": snap["size"],
            "resume_ms": resume_ms,
            "hash_ok": h == want,
            "ok": h == want,
        }),
        Err(e) => {
            json!({ "ms": snap_ms, "bytes": snap["size"], "resume_ms": resume_ms, "error": format!("hash on S: {e:#}"), "ok": false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        assert_eq!(
            Opts::parse(&["--env", "preview"]).unwrap(),
            Opts {
                size_mb: 1024,
                instance: "standard-2".into()
            }
        );
        assert_eq!(
            Opts::parse(&["--env", "preview", "--size-mb", "64", "--instance", "basic"])
                .unwrap()
                .size_mb,
            64
        );
        assert!(Opts::parse(&[]).is_err());
        assert!(Opts::parse(&["--env", "production"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--size-mb", "0"]).is_err());
        assert!(Opts::parse(&["--env", "preview", "--instance", "huge"]).is_err());
    }

    #[test]
    fn restored_ok_takes_either_target() {
        assert!(restored_ok(&json!({ "own_dir": { "hash_ok": true } })));
        assert!(restored_ok(
            &json!({ "own_dir": { "error": "x" }, "fallback": { "hash_ok": true } })
        ));
        assert!(!restored_ok(&json!({ "own_dir": { "hash_ok": false } })));
        assert!(!restored_ok(&json!({})));
    }

    #[test]
    fn scripts_quote_the_dir() {
        assert!(
            write_script("/workspace", 8)
                .contains("head -c 8M /dev/urandom > '/workspace/big.bin'")
        );
        assert!(hash_script("/workspace").starts_with("cd '/workspace' && "));
    }
}
