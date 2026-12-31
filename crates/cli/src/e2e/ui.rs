//! `cli e2e ui`: `sm ui` against a real hub (UX-004, docs/ux/customizing.md) under `wrangler dev
//! --local`, with the A2A Worker, and the desk Worker that serves `/v1/ui/profile` (client-api.md §5.17). The same code
//! as `sm ui <subcommand>` (`runner::uiconfig::cli::run`), with the folders and the session store
//! in a temp dir:
//!
//! 1. `sm ui login --email …`: email sign-in; the local hub (`DEV_FIXTURES=1`, `SIGNIN_EMAIL`)
//!    hands the link back, so no mail is read.
//! 2. Folder A: `init`, a theme from AGENTS.md's worked examples, `check`, `push` (version 1).
//! 3. Folder B: `init`, `pull`: B now assembles to A's profile.
//! 4. A pushes again; B's push is refused with `412` and told to pull; `push --force` wins.
//! 5. `check --remote` on a layout that hides Needs you: the hub's `422`, pointed at the file.
//! 6. `reset --remote`, then `pull` finds none; `logout`, then `push` says to sign in.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, ensure};
use runner::uiconfig::cli::{self, Stores};
use runner::uiconfig::session::SessionStore;
use runner::uiconfig::{agents, files};

use super::tracer::{self, TempDir};

/// The address the local hub lets sign in (a reserved test domain).
const EMAIL: &str = "e2e-owner@example.test";

/// Entry point for `cli e2e ui`.
pub async fn run() -> Result<()> {
    let started = Instant::now();
    let work = TempDir::create()?;
    let result = tokio::select! {
        result = stack(&work) => result,
        () = tracer::interrupted() => Err(anyhow!("interrupted; stopping wrangler")),
    };
    match &result {
        Ok(()) => println!("PASS e2e ui in {:.1}s", started.elapsed().as_secs_f64()),
        Err(_) => eprintln!("FAIL e2e ui after {:.1}s", started.elapsed().as_secs_f64()),
    }
    result
}

async fn stack(work: &TempDir) -> Result<()> {
    let vars = [format!("SIGNIN_EMAIL:{EMAIL}")];
    super::stack::local_hub_with(
        work,
        &vars,
        &["a2a-worker", "desk-worker"],
        |base| async move { exercise(&base, &work.path).await },
    )
    .await
}

/// `sm ui <words> --dir <dir>` (when `dir` is given); returns the outcome and what it printed.
async fn sm_ui(stores: &Stores, words: &[&str], dir: Option<&Path>) -> (Result<()>, String) {
    let mut args: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    if let Some(dir) = dir {
        args.extend(["--dir".to_owned(), dir.display().to_string()]);
    }
    let mut out = Vec::new();
    let result = match cli::parse(&args) {
        Ok(parsed) => cli::run(parsed, stores, &mut out).await,
        Err(usage) => Err(anyhow!(usage)),
    };
    let printed = String::from_utf8_lossy(&out).into_owned();
    println!("$ sm ui {}\n{}", words.join(" "), printed.trim_end());
    if let Err(error) = &result {
        println!("  error: {error}");
    }
    (result, printed)
}

async fn ok(stores: &Stores, words: &[&str], dir: Option<&Path>) -> Result<String> {
    let (result, printed) = sm_ui(stores, words, dir).await;
    result.with_context(|| format!("sm ui {}", words.join(" ")))?;
    Ok(printed)
}

async fn fails(stores: &Stores, words: &[&str], dir: Option<&Path>) -> Result<String> {
    let (result, printed) = sm_ui(stores, words, dir).await;
    let error = result
        .err()
        .ok_or_else(|| anyhow!("sm ui {} should have failed", words.join(" ")))?;
    Ok(format!("{printed}{error}"))
}

fn write_example(dir: &Path, title: &str) -> Result<()> {
    let (_, written) = agents::examples()
        .into_iter()
        .find(|(t, _)| t == title)
        .ok_or_else(|| anyhow!("no worked example {title:?} in AGENTS.md"))?;
    for (file, text) in written {
        std::fs::write(dir.join(&file), text).with_context(|| format!("write {file}"))?;
    }
    Ok(())
}

async fn exercise(base: &str, work: &Path) -> Result<()> {
    let stores = Stores {
        sessions: SessionStore::file_only(work.join("sm/session.json")),
        machine: None,
    };
    let (a, b) = (work.join("a/ui"), work.join("b/ui"));

    println!("== sign in (email link)");
    let printed = ok(&stores, &["login", "--hub", base, "--email", EMAIL], None).await?;
    ensure!(
        printed.starts_with(&format!("signed in to {base}")),
        "login: {printed}"
    );
    let stored = std::fs::read_to_string(work.join("sm/session.json"))?;
    ensure!(!printed.contains("smt_"), "the session token was printed");
    ensure!(stored.contains("smt_"), "the session was not stored");

    println!("== folder A: init, a worked example, check, push");
    ok(&stores, &["init"], Some(&a)).await?;
    ensure!(a.join("AGENTS.md").is_file(), "no AGENTS.md");
    ensure!(
        std::fs::read_to_string(a.join("AGENTS.md"))?
            .contains(&format!("{base}/v1/ui/schema/theme.json")),
        "AGENTS.md does not name the hub's schema URL"
    );
    write_example(&a, "make Needs you red")?;
    ok(&stores, &["check"], Some(&a)).await?;
    ok(&stores, &["check", "--remote"], Some(&a)).await?;
    let printed = ok(&stores, &["push"], Some(&a)).await?;
    ensure!(
        printed.starts_with(&format!("pushed version 1 to {base}")),
        "push: {printed}"
    );

    println!("== the schemas are public static files");
    let schema = reqwest::get(format!("{base}/v1/ui/schema/theme.json")).await?;
    ensure!(
        schema.status() == 200,
        "GET /v1/ui/schema/theme.json: {}",
        schema.status()
    );

    println!("== folder B: init, pull");
    ok(&stores, &["init"], Some(&b)).await?;
    let printed = ok(&stores, &["pull"], Some(&b)).await?;
    ensure!(printed.starts_with("pulled version 1"), "pull: {printed}");
    ensure!(
        b.join("themes/red.json").is_file(),
        "the theme did not come down"
    );
    ensure!(
        files::assemble(&a)?.profile == files::assemble(&b)?.profile,
        "B does not assemble to A's profile"
    );

    println!("== a stale folder is refused (412) until it pulls or forces");
    write_example(&a, "put the age before the title")?;
    ok(&stores, &["push"], Some(&a)).await?;
    write_example(&b, "hide Machines")?;
    let refused = fails(&stores, &["push"], Some(&b)).await?;
    ensure!(refused.contains("run `sm ui pull`"), "412: {refused}");
    let printed = ok(&stores, &["push", "--force"], Some(&b)).await?;
    ensure!(
        printed.starts_with("pushed version 3"),
        "push --force: {printed}"
    );

    println!("== the hub's 422 points at the file");
    std::fs::write(
        a.join("layouts/main.json"),
        "{\"home\": {\"groups\": [{\"id\": \"working\"}]}}\n",
    )?;
    let bundle = files::assemble(&a)?;
    let stored: serde_json::Value = serde_json::from_str(&stored)?;
    let token = stored["token"].as_str().unwrap_or_default();
    let api = runner::uiconfig::remote::HttpApi::new(base, token)?;
    let mut out = Vec::new();
    let refused = runner::uiconfig::remote::check_remote(&api, &bundle, &mut out).await;
    let printed = String::from_utf8_lossy(&out);
    ensure!(
        refused.is_err() && printed.starts_with("layouts/main.json: /home/groups: "),
        "422: {printed}"
    );
    ok(&stores, &["reset", "layouts/main.json"], Some(&a)).await?;

    println!("== reset --remote, logout");
    let printed = ok(&stores, &["reset", "--remote"], Some(&a)).await?;
    ensure!(
        printed.starts_with("deleted your UI profile"),
        "reset --remote: {printed}"
    );
    let printed = ok(&stores, &["pull"], Some(&a)).await?;
    ensure!(
        printed.contains("has no UI profile for you yet"),
        "pull after reset: {printed}"
    );
    ok(&stores, &["logout"], None).await?;
    let refused = fails(&stores, &["push"], Some(&a)).await?;
    ensure!(
        refused.contains("run `sm ui login"),
        "push after logout: {refused}"
    );
    Ok(())
}
