//! `cli e2e <check>`: end-to-end checks.

pub mod app;
pub mod attachments;
pub mod byo;
pub mod checkpoint;
pub mod connect;
pub mod omp;
pub mod rc;
mod stack;
pub mod tracer;
pub mod ui;
pub mod wake;

use anyhow::{Result, bail};

/// Runs the named end-to-end check.
pub async fn run(args: &[&str]) -> Result<()> {
    match args {
        ["tracer"] => tracer::run().await,
        ["attachments"] => attachments::run().await,
        ["app"] => app::run().await,
        ["rc"] => rc::run().await,
        ["omp"] => omp::run().await,
        ["byo"] => byo::run().await,
        ["connect"] => connect::run().await,
        ["ui"] => ui::run().await,
        ["wake"] => wake::run().await,
        // M1A-012, against the deployed preview Worker (or `--dry-run`).
        ["checkpoint", rest @ ..] => checkpoint::run(rest).await,
        // Not a check: `sm connect` through the dev route, for herdr's `--via` in that check.
        ["connect-via", base, target, line] => connect::via(base, target, line).await,
        // Not a check: the computer alone, for a check that drives a phone screen against it
        // (ui/e2e/rc.test.tsx, with the nsh app as the phone, through ui/e2e/rcctl.mjs).
        ["rc-runner"] => rc::runner_main().await,
        // Not a check: the agent process the attachments check's stub harness starts.
        ["attachments-agent"] => attachments::agent().await,
        // Not a check: the agent process the wake check's stub harness starts.
        ["wake-agent"] => wake::agent().await,
        _ => bail!(
            "usage: cli e2e tracer | cli e2e attachments | cli e2e app | cli e2e rc | cli e2e omp | cli e2e connect | cli e2e byo | cli e2e ui | cli e2e wake | cli e2e checkpoint --env preview [--dry-run]"
        ),
    }
}
