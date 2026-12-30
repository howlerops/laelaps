//! The pieces every hub-backed e2e check shares (M3-017b):
//!
//! - [`local_hub`]: builds the hub, applies the D1 migrations, starts `wrangler dev --local` on a
//!   free port, runs the check against it and stops wrangler, whatever the check returned.
//! - [`runner_core`]: wires acp-mock → bridge → tunnel client in-process, runs a client against
//!   the hub while they run, then shuts the runner side down in order.

use std::future::Future;

use anyhow::{Context, Result};
use tokio::sync::{mpsc, oneshot};

use super::tracer::{self, TempDir, Wrangler};

/// The agent id the in-process runner reports (acp-mock).
pub(super) const AGENT_ID: &str = "agt_acp_mock";

/// Runs `check` against a fresh local hub at `http://127.0.0.1:<port>` (its argument). `vars`
/// are extra `NAME:value` bindings for wrangler; only their names are printed.
pub(super) async fn local_hub<T, F, Fut>(work: &TempDir, vars: &[String], check: F) -> Result<T>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    local_hub_with(work, vars, &[], check).await
}

/// [`local_hub`] with the sibling Workers in `siblings` (`flows-worker`, `a2a-worker`, `desk-worker`) running in
/// the same wrangler session, for checks that call the routes they serve.
pub(super) async fn local_hub_with<T, F, Fut>(
    work: &TempDir,
    vars: &[String],
    siblings: &[&str],
    check: F,
) -> Result<T>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let hub_dir = tracer::hub_dir()?;
    tracer::build_hub(&hub_dir, work).await?;

    println!("== d1 migrations (local)");
    tracer::migrate(&hub_dir, work)?;

    let port = tracer::free_port()?;
    let base = format!("http://127.0.0.1:{port}");
    let names: Vec<&str> = vars
        .iter()
        .map(|var| var.split_once(':').map_or(var.as_str(), |(name, _)| name))
        .collect();
    if names.is_empty() {
        println!("== wrangler dev --local on port {port}");
    } else {
        println!(
            "== wrangler dev --local on port {port} ({} for this run)",
            names.join(", ")
        );
    }
    let wrangler = Wrangler::start_with(&hub_dir, port, work, vars, siblings)?;
    wrangler.wait_ready(&base).await?;
    let checked = check(base).await;
    let stopped = wrangler.stop();
    let value = checked?;
    stopped?;
    println!("wrangler stopped");
    Ok(value)
}

/// Runs acp-mock (the tracer script), the bridge and the tunnel client for `machine_id`, and
/// `client` (given the workspace path) against the hub at `base` while they run. A runner piece
/// that ends first fails the check. Then the tunnel closes with `normal`, which drops the
/// command channel and ends the bridge; the agent ends when the bridge drops its pipe.
pub(super) async fn runner_core<T, F, Fut>(base: &str, machine_id: &str, client: F) -> Result<T>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let script =
        acp_mock::Script::from_value(&tracer::script()).context("the acp-mock tracer script")?;
    let (client_io, agent_io) = tokio::io::duplex(1 << 16);
    let (agent_reader, agent_writer) = tokio::io::split(agent_io);
    let agent = tokio::spawn(acp_mock::run(script, agent_reader, agent_writer));

    let (command_tx, command_rx) = mpsc::channel(64);
    let (event_tx, event_rx) = mpsc::channel(256);
    let (client_reader, client_writer) = tokio::io::split(client_io);
    let cwd = std::env::current_dir().context("current dir")?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let mut bridge = tokio::spawn(sidecar::tracer::run(
        sidecar::tracer::BridgeConfig {
            machine_id: machine_id.to_owned(),
            agent_id: AGENT_ID.to_owned(),
            cwd,
        },
        client_reader,
        client_writer,
        command_rx,
        event_tx,
    ));

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let ws_base = base.replacen("http", "ws", 1);
    let mut tunnel = tokio::spawn(runner::tracer::run(
        runner::tracer::TunnelConfig {
            hub_ws_base: ws_base,
            machine_id: machine_id.to_owned(),
            runner_version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        event_rx,
        command_tx,
        async {
            let _ = shutdown_rx.await;
        },
    ));

    let observed = tokio::select! {
        observed = client(cwd_text) => observed,
        result = &mut bridge => Err(tracer::task_ended("bridge", result)),
        result = &mut tunnel => Err(tracer::task_ended("tunnel client", result)),
    };

    let _ = shutdown_tx.send(());
    if !tunnel.is_finished() {
        match tokio::time::timeout(tracer::STOP_TIMEOUT, &mut tunnel).await {
            Ok(Ok(Err(error))) => tracing::warn!("tunnel client: {error:#}"),
            Ok(_) => {}
            Err(_) => tunnel.abort(),
        }
    }
    if !bridge.is_finished()
        && tokio::time::timeout(tracer::STOP_TIMEOUT, &mut bridge)
            .await
            .is_err()
    {
        bridge.abort();
    }
    agent.abort();
    observed
}
