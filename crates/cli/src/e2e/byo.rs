//! `cli e2e byo`: a third-party A2A agent, registered by URL, answering in a thread (M5-013).
//!
//! The agent is `examples/byo-agent/agent.py`, a process of its own (Python standard library
//! only) that knows nothing of this repo but the A2A 1.0 wire. The hub is the stack of
//! `e2e tracer` ([`super::stack::local_hub_with`]): the hub, flows and A2A Workers under
//! `wrangler dev --local` with dev fixtures (which let the card fetch reach a loopback address).
//!
//! The run:
//! 1. The agent is registered by URL: the A2A Worker fetches its card.
//! 2. It is asked into a thread. Its first stream is cut mid-event (`--drop-first-stream`); the
//!    hub resubscribes, the agent replays the task from the start, and the thread gets each
//!    event once: the agent's messages as chat, its `notes.md` artifact as one more message,
//!    and one finished run.
//! 3. The same ask again (same message id) adds nothing and does not call the agent.
//! 4. The same agent, reached through `sm rc` instead (M2B-018): the runner lists its URL in
//!    `relays.json`, the agent is registered `via_machine_id`, and a second ask's card fetch and
//!    stream go through the tunnel.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use runner::login::{CredentialStore, Login};
use runner::server::{self, Options, PermissionMode};
use runner::trust::Audit;
use runner::tunnel::Timing;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

use super::tracer::{self, TempDir};

const DEV_TOKEN: &str = "dev";
const WAIT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const NOTE: &str = "Ship the relay before the holidays";

/// Entry point for `cli e2e byo`.
pub async fn run() -> Result<()> {
    let started = Instant::now();
    let work = TempDir::create()?;
    let result = tokio::select! {
        result = stack(&work) => result,
        () = tracer::interrupted() => Err(anyhow!("interrupted; stopping wrangler")),
    };
    match &result {
        Ok(()) => println!("PASS e2e byo in {:.1}s", started.elapsed().as_secs_f64()),
        Err(_) => eprintln!("FAIL e2e byo after {:.1}s", started.elapsed().as_secs_f64()),
    }
    result
}

async fn stack(work: &TempDir) -> Result<()> {
    let (mut agent, origin) = start_agent(&work.path).await?;
    println!("== the sample agent listens on {origin}");
    let checked =
        super::stack::local_hub_with(work, &[], &["flows-worker", "a2a-worker"], |base| {
            let origin = origin.clone();
            async move { exercise(&base, &origin, work).await }
        })
        .await;
    let _ = agent.kill().await;
    checked
}

/// `python3 examples/byo-agent/agent.py --port 0 --drop-first-stream`; its first line names the
/// port.
async fn start_agent(work: &Path) -> Result<(Child, String)> {
    let script = repo_root()?.join("examples/byo-agent/agent.py");
    ensure!(script.is_file(), "no sample agent at {}", script.display());
    let log = fs::File::create(work.join("byo-agent.log")).context("agent log")?;
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--port", "0", "--drop-first-stream"])
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .context("start python3 (the sample agent needs Python 3)")?;
    let stdout = child.stdout.take().context("agent stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .context("the sample agent did not start")??
        .context("the sample agent exited")?;
    let origin = line
        .strip_prefix("listening on ")
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("unexpected first line from the agent: {line}"))?;
    Ok((child, origin))
}

fn repo_root() -> Result<PathBuf> {
    let hub = tracer::hub_dir()?;
    hub.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow!("no repo root above {}", hub.display()))
}

async fn exercise(base: &str, origin: &str, work: &TempDir) -> Result<()> {
    let api = Api::new(base);

    println!("== 1. register the agent by URL");
    let agent = api
        .add_agent("note-taker", &format!("{origin}/"), None)
        .await?;
    let id = agent["id"].as_str().context("agent id")?.to_owned();
    ensure!(
        agent["card"]["name"] == "note-taker",
        "the card was not fetched: {agent}"
    );
    println!("registered {id} (card {})", agent["card_url"]);

    println!("== 2. ask it into a thread (its first stream drops)");
    let (machine, _) = api.machine("byo").await?;
    let thread = api.thread(&machine).await?;
    let ask = json!({ "thread_id": thread, "text": NOTE, "message_id": "msg_e2e_byo_1" });
    let answer = api.ask(&id, &ask).await?;
    println!("answer: {answer}");
    ensure!(
        answer["resubscribes"] == 1,
        "the dropped stream was not resubscribed: {answer}"
    );
    let task = answer["task_id"].as_str().context("task id")?.to_owned();
    let calls = agent_calls(origin).await?;
    ensure!(
        calls == ["SendStreamingMessage", "SubscribeToTask"],
        "the agent saw {calls:?}"
    );
    check_turn(&api.task_events(&thread, &task).await?)?;
    println!("the thread has the agent's chat and its notes.md artifact, each event once");

    println!("== 3. the same ask again: nothing new");
    let before = api.thread_events(&thread).await?.len();
    let again = api.ask(&id, &ask).await?;
    let after = api.thread_events(&thread).await?.len();
    ensure!(
        after == before,
        "the repeated ask added events ({before} then {after}): {again}"
    );
    ensure!(
        agent_calls(origin).await?.len() == 2,
        "the repeated ask called the agent"
    );
    println!("no new events, no new call");

    println!("== 4. the same agent through sm rc (relayed, M2B-018)");
    relayed(&api, origin, work).await?;
    Ok(())
}

/// Step 4: `sm rc` with the agent's URL in `relays.json`.
async fn relayed(api: &Api, origin: &str, work: &TempDir) -> Result<()> {
    let (machine, credential) = api.machine("relay").await?;
    let root = work.path.join("relay");
    let state = root.join("state");
    let home = root.join("home");
    for dir in [&state, &home] {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let listed = runner::relay::add(&state, &Audit::new(&state), &format!("{origin}/"), "e2e")?;
    println!("relays.json lists {listed}");
    let credentials = root.join("credential.json");
    CredentialStore::file_only(credentials.clone()).save(&Login {
        hub: api.base.clone(),
        machine_id: machine.clone(),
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
        allow_connect: false,
        launch: None,
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let runner = tokio::spawn(server::run(options, async {
        let _ = stop_rx.await;
    }));
    let checked = relayed_checks(api, origin, &machine).await;
    let _ = stop_tx.send(());
    let stopped = match tokio::time::timeout(STOP_TIMEOUT, runner).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => Err(anyhow!("runner task: {join}")),
        Err(_) => Err(anyhow!("runner did not stop")),
    };
    checked?;
    stopped
}

async fn relayed_checks(api: &Api, origin: &str, machine: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        let row = api.machine_row(machine).await?;
        if row["capabilities"]["relays"] == json!([format!("{origin}/")]) {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "the machine never listed its relay: {row}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("the hub lists the machine's relay");
    let before = agent_calls(origin).await?.len();
    let agent = api
        .add_agent("note-taker-lan", &format!("{origin}/"), Some(machine))
        .await?;
    ensure!(agent["relay_machine_id"] == machine, "not relayed: {agent}");
    let id = agent["id"].as_str().context("agent id")?.to_owned();
    let thread = api.thread(machine).await?;
    let answer = api
        .ask(
            &id,
            &json!({ "thread_id": thread, "text": NOTE, "message_id": "msg_e2e_byo_2" }),
        )
        .await?;
    let task = answer["task_id"].as_str().context("task id")?.to_owned();
    let calls = agent_calls(origin).await?;
    ensure!(
        calls[before..] == ["SendStreamingMessage"],
        "through the relay the agent saw {:?}",
        &calls[before..]
    );
    check_turn(&api.task_events(&thread, &task).await?)?;
    println!("registered {id} via {machine}; the ask went through the tunnel");
    Ok(())
}

/// The turn the sample agent makes, read from the thread: its three chat messages and the
/// artifact, each started once, and one finished run.
fn check_turn(events: &[Value]) -> Result<()> {
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| e["event"]["type"].as_str())
        .collect();
    ensure!(
        kinds.first() == Some(&"UserMessage"),
        "the turn does not start with the ask: {kinds:?}"
    );
    ensure!(
        kinds.iter().filter(|k| **k == "RunFinished").count() == 1,
        "not one finished run: {kinds:?}"
    );
    let mut starts: Vec<&str> = events
        .iter()
        .filter(|e| e["event"]["type"] == "TextMessageStart")
        .filter_map(|e| e["event"]["message_id"].as_str())
        .collect();
    let count = starts.len();
    starts.sort_unstable();
    starts.dedup();
    ensure!(starts.len() == count, "a message started twice: {kinds:?}");
    let text = |id_end: &str| -> String {
        events
            .iter()
            .filter(|e| e["event"]["type"] == "TextMessageContent")
            .filter(|e| {
                e["event"]["message_id"]
                    .as_str()
                    .is_some_and(|id| id.ends_with(id_end))
            })
            .filter_map(|e| e["event"]["delta"].as_str())
            .collect()
    };
    for (end, want) in [
        ("_1", "Reading your note."),
        ("_2", "Counted 6 words."),
        ("_3", "Done: the summary is in notes.md."),
    ] {
        ensure!(text(end) == want, "message *{end} reads {:?}", text(end));
    }
    let notes = text("notes");
    ensure!(
        notes == "# Summary\n\n- 6 words\n- starts with: Ship\n",
        "the artifact reads {notes:?}"
    );
    Ok(())
}

async fn agent_calls(origin: &str) -> Result<Vec<String>> {
    let answer: Value = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(format!("{origin}/calls"))
        .send()
        .await
        .context("GET the agent's calls")?
        .json()
        .await?;
    Ok(answer["calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default())
}

/// The hub's `/v1` routes with the dev bearer.
struct Api {
    base: String,
    http: reqwest::Client,
}

impl Api {
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            http: reqwest::Client::new(),
        }
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, String)> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}/v1{path}", self.base))
            .bearer_auth(DEV_TOKEN)
            .timeout(WAIT);
        if path == "/threads" {
            request = request.header("Idempotency-Key", format!("idk_byo_{}", now_nanos()));
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = response.status().as_u16();
        Ok((status, response.text().await?))
    }

    async fn json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        want: u16,
    ) -> Result<Value> {
        let (status, text) = self.call(method.clone(), path, body).await?;
        ensure!(
            status == want,
            "{method} {path} answered HTTP {status}: {text}"
        );
        serde_json::from_str(&text).with_context(|| format!("{method} {path}: {text}"))
    }

    async fn add_agent(&self, name: &str, url: &str, via: Option<&str>) -> Result<Value> {
        let mut body = json!({ "kind": "byo", "name": name, "url": url });
        if let Some(machine) = via {
            body["via_machine_id"] = json!(machine);
        }
        Ok(self
            .json(reqwest::Method::POST, "/agents", Some(&body), 201)
            .await?["agent"]
            .clone())
    }

    /// A machine row (and its credential) in the dev org.
    async fn machine(&self, name: &str) -> Result<(String, String)> {
        let created = self
            .json(
                reqwest::Method::POST,
                "/machines",
                Some(&json!({ "name": format!("e2e-{name}"), "kind": "local" })),
                201,
            )
            .await?;
        let id = created["machine"]["id"].as_str().context("machine id")?;
        let credential = created["credential"].as_str().context("credential")?;
        Ok((id.to_owned(), credential.to_owned()))
    }

    async fn machine_row(&self, machine: &str) -> Result<Value> {
        let listed = self
            .json(reqwest::Method::GET, "/machines", None, 200)
            .await?;
        Ok(listed["machines"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["machine_id"] == machine))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn thread(&self, machine: &str) -> Result<String> {
        let created = self
            .json(
                reqwest::Method::POST,
                "/threads",
                Some(&json!({
                    "machine_id": machine,
                    "agent": "claude",
                    "workspace": { "path": "/tmp/work" },
                    "permission_mode": "default",
                    "title": "Outside agent",
                })),
                201,
            )
            .await?;
        created["thread"]["thread_id"]
            .as_str()
            .or_else(|| created["thread_id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("no thread id in {created}"))
    }

    async fn ask(&self, agent: &str, body: &Value) -> Result<Value> {
        self.json(
            reqwest::Method::POST,
            &format!("/agents/{agent}/messages"),
            Some(body),
            200,
        )
        .await
    }

    async fn thread_events(&self, thread: &str) -> Result<Vec<Value>> {
        let (status, text) = self
            .call(
                reqwest::Method::GET,
                &format!("/threads/{thread}/export"),
                None,
            )
            .await?;
        if status != 200 {
            bail!("export answered HTTP {status}: {text}");
        }
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).with_context(|| format!("export line {line}")))
            .collect()
    }

    async fn task_events(&self, thread: &str, task: &str) -> Result<Vec<Value>> {
        Ok(self
            .thread_events(thread)
            .await?
            .into_iter()
            .filter(|envelope| envelope["task_id"] == task)
            .collect())
    }
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}
