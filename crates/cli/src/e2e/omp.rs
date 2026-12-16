//! `cli e2e omp`: an omp session followed from the phone through a real hub (M7-006 part 2).
//!
//! The stack of `e2e tracer` ([`super::tracer`]): the hub bundle built with worker-build, the D1
//! migrations, and `wrangler dev --local` on a free port. The runner is `sm rc` server mode,
//! in-process (`runner::server::run`), which listens on `<state dir>/omp.sock`.
//!
//! **omp** is played by this check: it connects to the socket and writes the lines the
//! `@sprite-machine/omp-bridge` extension writes (docs/specs/omp-bridge.md), and reads what `sm`
//! writes back. Real omp through the same socket is checked by `packages/omp-bridge/e2e/run.sh`.
//!
//! **The phone** is a headless client-core on the real `/v1` routes: it follows the session's
//! thread and answers through the outbox.
//!
//! The run:
//! 1. omp says hello; the hub lists the thread `th_omp_<session id>`, agent `omp`.
//! 2. A turn asks for approval. The phone answers "Allow for this session"; omp gets
//!    `resolve_approval` with `session`, reports it resolved, runs the tool and finishes.
//! 3. A second turn runs a tool. The phone cancels it; omp gets `cancel` and ends the turn
//!    `aborted`, which the phone sees as `RunError{cancelled}`.
//! 4. omp closes the socket with `shutdown`.
//!
//! It passes when the phone's live transcript and a fresh replay from the hub are the same, with
//! `seq` 1..N without a gap, the turn shape below, and the interrupt resolved exactly once.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use client_core::{
    Applied, Cache, Clock, HttpTransport, Intent, IntentState, Outbox, RetryPolicy, Subscription,
    SubscriptionError, SystemClock, SystemRandom, ThreadSync,
};
use protocol::tunnel::Outcome;
use protocol::turn_event::{Envelope, Event, RunOutcome, RunReason};
use runner::login::{CredentialStore, Login};
use runner::omp_bridge;
use runner::server::{self, Options, PermissionMode};
use runner::tunnel::Timing;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::oneshot;

use super::tracer::{self, TempDir, Wrangler};

const DEV_TOKEN: &str = "dev";
const SESSION_ID: &str = "01E2E-0MP";
const WAIT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RECONNECTS: u32 = 5;

/// Entry point for `cli e2e omp`.
pub async fn run() -> Result<()> {
    let started = Instant::now();
    let work = TempDir::create()?;
    let result = tokio::select! {
        result = stack(&work) => result,
        () = tracer::interrupted() => Err(anyhow!("interrupted; stopping wrangler")),
    };
    match &result {
        Ok(()) => println!("PASS e2e omp in {:.1}s", started.elapsed().as_secs_f64()),
        Err(_) => eprintln!("FAIL e2e omp after {:.1}s", started.elapsed().as_secs_f64()),
    }
    result
}

async fn stack(work: &TempDir) -> Result<()> {
    let hub_dir = tracer::hub_dir()?;
    tracer::build_hub(&hub_dir, work).await?;
    println!("== d1 migrations (local)");
    tracer::migrate(&hub_dir, work)?;
    let port = tracer::free_port()?;
    let base = format!("http://127.0.0.1:{port}");
    println!("== wrangler dev --local on port {port}");
    let wrangler = Wrangler::start(&hub_dir, port, work, &[])?;
    wrangler.wait_ready(&base).await?;
    let checked = exercise(&base, work).await;
    let stopped = wrangler.stop();
    checked?;
    stopped?;
    println!("wrangler stopped");
    Ok(())
}

/// Starts the machine and the runner, runs the checks, then stops the runner.
async fn exercise(base: &str, work: &TempDir) -> Result<()> {
    println!("== machine and credential (dev routes)");
    let machine_id = tracer::create_machine(base).await?;
    let credential = mint_credential(base, &machine_id).await?;

    let root = &work.path;
    let state = root.join("state");
    let home = root.join("home");
    let bin = root.join("bin");
    let project = root.join("project");
    for dir in [&state, &home, &bin, &project] {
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
        cwd: project.clone(),
        home,
        path_env: OsString::from(bin),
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
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let runner = tokio::spawn(server::run(options, async {
        let _ = stop_rx.await;
    }));

    let checked = checks(base, &state, &project).await;
    let _ = stop_tx.send(());
    let stopped = match tokio::time::timeout(STOP_TIMEOUT, runner).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => Err(anyhow!("runner task: {join}")),
        Err(_) => Err(anyhow!("runner did not stop")),
    };
    checked?;
    stopped
}

async fn checks(base: &str, state: &Path, project: &Path) -> Result<()> {
    let api = format!("{base}/v1");
    let socket = omp_bridge::socket_path(state);
    let mut omp = Omp::connect(&socket).await?;
    println!("omp connected to {}", socket.display());

    // 1. The session becomes a hub thread.
    println!("== 1. omp session -> hub thread");
    omp.say(json!({"kind": "session", "session_id": SESSION_ID, "cwd": project}))
        .await?;
    let thread = omp_bridge::thread_id_for(SESSION_ID);
    let listed = find_thread(&api, &thread).await?;
    ensure!(
        listed["agent"] == "omp",
        "the thread's agent is {}, expected omp: {listed}",
        listed["agent"]
    );
    println!(
        "the hub lists {thread} (agent omp, title {})",
        listed["title"]
    );
    let mut phone = Phone::connect(&api, &thread).await?;

    // 2. An approval answered from the phone.
    println!("== 2. approval answered on the phone");
    omp.say(json!({"kind": "run_started", "reason": "prompt", "prompt": "list files"}))
        .await?;
    omp.say(json!({"kind": "text_delta", "message_id": "m1", "delta": "Listing."}))
        .await?;
    omp.say(json!({
        "kind": "approval_requested", "approval_id": "ap1", "tool_call_id": "tc1",
        "tool_name": "bash", "prompt": "Run ls -la?", "answerable": true
    }))
    .await?;
    let interrupt = phone.until_interrupt().await?;
    println!("the phone sees interrupt {interrupt}");
    phone.answer(&interrupt, "allow_always").await?;
    let line = omp.hear().await?;
    ensure!(
        line == json!({"kind": "resolve_approval", "approval_id": "ap1", "answer": "session"}),
        "omp got {line}, expected resolve_approval ap1 session"
    );
    println!("omp got: {line}");
    omp.say(json!({"kind": "approval_resolved", "approval_id": "ap1", "approved": true, "by": "extension"}))
        .await?;
    omp.say(json!({"kind": "tool_start", "tool_call_id": "tc1", "tool_name": "bash", "args": {"command": "ls -la"}}))
        .await?;
    omp.say(json!({
        "kind": "tool_end", "tool_call_id": "tc1", "tool_name": "bash", "is_error": false,
        "result": {"content": [{"type": "text", "text": "a.rs"}]}
    }))
    .await?;
    omp.say(json!({"kind": "text_delta", "message_id": "m2", "delta": "One file."}))
        .await?;
    omp.say(json!({"kind": "run_finished", "stop_reason": "stop"}))
        .await?;
    phone
        .until("the first turn's end", |seen| finished_runs(seen) == 1)
        .await?;
    println!("the first turn finished");

    // 3. A turn cancelled from the phone.
    println!("== 3. cancel from the phone");
    omp.say(json!({"kind": "run_started", "reason": "prompt", "prompt": "build it"}))
        .await?;
    omp.say(json!({"kind": "tool_start", "tool_call_id": "tc2", "tool_name": "bash", "args": {"command": "cargo build"}}))
        .await?;
    let task = phone.until_running_task().await?;
    phone.cancel(&task).await?;
    let line = omp.hear().await?;
    ensure!(
        line == json!({"kind": "cancel"}),
        "omp got {line}, expected cancel"
    );
    println!("omp got: {line}");
    omp.say(json!({
        "kind": "tool_end", "tool_call_id": "tc2", "tool_name": "bash", "is_error": true,
        "result": {"content": [{"type": "text", "text": "aborted"}]}
    }))
    .await?;
    omp.say(json!({"kind": "run_finished", "stop_reason": "aborted"}))
        .await?;
    phone
        .until("the cancelled turn's end", |seen| finished_runs(seen) == 2)
        .await?;
    println!("the second turn ended cancelled");

    // 4. omp leaves.
    omp.say(json!({"kind": "shutdown"})).await?;
    drop(omp);
    phone.quiet(Duration::from_millis(500)).await?;

    println!("== event sequence (seq · type · detail)");
    for envelope in &phone.seen {
        println!("{:>3} {}", envelope.seq, tracer::describe(envelope));
    }
    check(&phone.seen, &interrupt)?;
    let replayed = replay(&api, &thread, phone.seen.len()).await?;
    ensure!(
        serde_json::to_value(&replayed)? == serde_json::to_value(&phone.seen)?,
        "a fresh replay from the hub differs from what the phone followed live"
    );
    println!("a fresh replay from the hub equals the live transcript");
    Ok(())
}

/// Turns that ended (finished, failed or cancelled), not the interrupt pause.
fn finished_runs(seen: &[Envelope]) -> usize {
    seen.iter()
        .filter(|e| match &e.event {
            Event::RunFinished(f) => matches!(f.outcome, RunOutcome::Success { .. }),
            Event::RunError(_) => true,
            _ => false,
        })
        .count()
}

fn check(seen: &[Envelope], interrupt: &str) -> Result<()> {
    for (i, envelope) in seen.iter().enumerate() {
        ensure!(
            envelope.seq == i as u64 + 1,
            "seq {} at position {}, expected {}",
            envelope.seq,
            i,
            i + 1
        );
    }
    let shape: Vec<String> = seen
        .iter()
        .filter(|e| {
            !matches!(
                e.event,
                Event::StateSnapshot(_) | Event::StateDelta(_) | Event::Presence(_)
            )
        })
        .map(shape_of)
        .collect();
    let expected = [
        "UserMessage",
        "RunStarted{prompt}",
        "TextMessageStart",
        "TextMessageContent",
        "TextMessageEnd",
        // The approval's tool call; it starts again (an upsert, §4.3) when omp runs it.
        "ToolCallStart",
        "Interrupt",
        "RunFinished{interrupt}",
        "InterruptResolved",
        "RunStarted{resume}",
        "ToolCallStart",
        "ToolCallArgs",
        "ToolCallResult",
        "ToolCallEnd",
        "TextMessageStart",
        "TextMessageContent",
        "TextMessageEnd",
        "RunFinished{success:Some(EndTurn)}",
        "UserMessage",
        "RunStarted{prompt}",
        "ToolCallStart",
        "ToolCallArgs",
        "ToolCallResult",
        "ToolCallEnd",
        "RunError{Cancelled}",
    ];
    ensure!(
        shape == expected,
        "unexpected event stream:\n  got      {shape:?}\n  expected {expected:?}"
    );
    let resolved = seen
        .iter()
        .filter(|e| matches!(&e.event, Event::InterruptResolved(r) if r.interrupt_id == interrupt))
        .count();
    ensure!(
        resolved == 1,
        "the interrupt was resolved {resolved} times, expected once"
    );
    println!(
        "stream has the expected turns; seq 1..={} without a gap; the interrupt resolved once",
        seen.len()
    );
    Ok(())
}

fn shape_of(envelope: &Envelope) -> String {
    match &envelope.event {
        Event::RunStarted(r) => match r.reason {
            RunReason::Prompt => "RunStarted{prompt}".to_owned(),
            RunReason::Resume => "RunStarted{resume}".to_owned(),
            RunReason::Retry => "RunStarted{retry}".to_owned(),
        },
        Event::RunFinished(r) => match &r.outcome {
            RunOutcome::Success { stop_reason } => {
                format!("RunFinished{{success:{stop_reason:?}}}")
            }
            RunOutcome::Interrupt { .. } => "RunFinished{interrupt}".to_owned(),
        },
        Event::RunError(e) => format!("RunError{{{:?}}}", e.reason),
        other => other.type_name().to_owned(),
    }
}

// ---- omp's side of the socket ------------------------------------------------------------------

struct Omp {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Omp {
    /// Connects once `sm rc` has bound the socket.
    async fn connect(socket: &Path) -> Result<Self> {
        let deadline = Instant::now() + WAIT;
        loop {
            match UnixStream::connect(socket).await {
                Ok(stream) => {
                    let (reader, writer) = stream.into_split();
                    return Ok(Self {
                        lines: BufReader::new(reader).lines(),
                        writer,
                    });
                }
                Err(error) if Instant::now() < deadline => {
                    tracing::debug!("omp socket not ready: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("connect {}", socket.display()));
                }
            }
        }
    }

    /// Writes one extension line (`v: 1` added).
    async fn say(&mut self, mut line: Value) -> Result<()> {
        line["v"] = json!(1);
        let mut text = line.to_string();
        text.push('\n');
        self.writer
            .write_all(text.as_bytes())
            .await
            .context("write to the omp socket")
    }

    /// The next line `sm` writes to omp.
    async fn hear(&mut self) -> Result<Value> {
        let line = tokio::time::timeout(WAIT, self.lines.next_line())
            .await
            .map_err(|_| anyhow!("sm wrote nothing to omp"))?
            .context("read the omp socket")?
            .ok_or_else(|| anyhow!("sm closed the omp socket"))?;
        serde_json::from_str(&line).with_context(|| format!("sm wrote {line:?}"))
    }
}

// ---- the phone --------------------------------------------------------------------------------

struct Phone {
    api: String,
    thread: String,
    cache: Cache,
    outbox: Outbox,
    transport: HttpTransport,
    rng: SystemRandom,
    subscription: Subscription,
    seen: Vec<Envelope>,
}

impl Phone {
    async fn connect(api: &str, thread: &str) -> Result<Self> {
        let cache = Cache::open_in_memory()?;
        let outbox = Outbox::load(&cache, RetryPolicy::default())?;
        let subscription = Subscription::connect(
            api,
            ThreadSync::new(thread.to_owned()),
            Some(DEV_TOKEN.to_owned()),
        )
        .await
        .context("subscribe to the thread")?;
        Ok(Self {
            api: api.to_owned(),
            thread: thread.to_owned(),
            cache,
            outbox,
            transport: HttpTransport::new(Some(DEV_TOKEN.to_owned())),
            rng: SystemRandom,
            subscription,
            seen: Vec::new(),
        })
    }

    /// Reads the thread until `done` holds for what has been seen.
    async fn until(&mut self, what: &str, done: impl Fn(&[Envelope]) -> bool) -> Result<()> {
        let deadline = Instant::now() + WAIT;
        while !done(&self.seen) {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| anyhow!("timed out waiting for {what}"))?;
            match tokio::time::timeout(remaining, next_applied(&mut self.subscription)).await {
                Ok(applied) => {
                    if let Applied::Event(envelope) = applied? {
                        self.seen.push(*envelope);
                    }
                }
                Err(_) => bail!("timed out waiting for {what}"),
            }
        }
        Ok(())
    }

    async fn quiet(&mut self, span: Duration) -> Result<()> {
        let deadline = Instant::now() + span;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if let Ok(applied) =
                tokio::time::timeout(remaining, next_applied(&mut self.subscription)).await
                && let Applied::Event(envelope) = applied?
            {
                self.seen.push(*envelope);
            }
        }
        Ok(())
    }

    async fn until_interrupt(&mut self) -> Result<String> {
        let find = |seen: &[Envelope]| {
            seen.iter().find_map(|e| match &e.event {
                Event::Interrupt(i) => Some(i.interrupt_id.clone()),
                _ => None,
            })
        };
        self.until("the approval", |seen| find(seen).is_some())
            .await?;
        find(&self.seen).ok_or_else(|| anyhow!("no interrupt"))
    }

    /// The task of the latest run once its tool call has started.
    async fn until_running_task(&mut self) -> Result<String> {
        let find = |seen: &[Envelope]| {
            seen.iter().rev().find_map(|e| match &e.event {
                Event::ToolCallStart(t) if t.tool_call_id.contains("tc2") => e.task_id.clone(),
                _ => None,
            })
        };
        self.until("the second turn's tool call", |seen| find(seen).is_some())
            .await?;
        find(&self.seen).ok_or_else(|| anyhow!("no task for the second turn"))
    }

    async fn answer(&mut self, interrupt_id: &str, option_id: &str) -> Result<()> {
        let status = self
            .send(Intent::Approval {
                thread_id: self.thread.clone(),
                interrupt_id: interrupt_id.to_owned(),
                outcome: Outcome::Selected {
                    option_id: option_id.to_owned(),
                },
                resolved_by: None,
            })
            .await?;
        ensure!(status == 200, "the answer got HTTP {status}, expected 200");
        Ok(())
    }

    async fn cancel(&mut self, task_id: &str) -> Result<()> {
        let status = self
            .send(Intent::Cancel {
                thread_id: self.thread.clone(),
                task_id: task_id.to_owned(),
            })
            .await?;
        ensure!((200..300).contains(&status), "the cancel got HTTP {status}");
        Ok(())
    }

    async fn send(&mut self, intent: Intent) -> Result<u16> {
        let local_id = self
            .outbox
            .enqueue(&self.cache, intent, SystemClock.now_ms())?;
        self.outbox
            .flush(
                &self.cache,
                &self.transport,
                &self.api,
                &SystemClock,
                &mut self.rng,
            )
            .await?;
        let entry = self
            .outbox
            .get(local_id)
            .ok_or_else(|| anyhow!("outbox entry {local_id} vanished"))?;
        match &entry.state {
            IntentState::Done { status, .. } | IntentState::Conflict { status, .. } => Ok(*status),
            IntentState::Rejected { status, error } => {
                Err(anyhow!("request refused with HTTP {status}: {error}"))
            }
            other => Err(anyhow!("request not answered: {other:?}")),
        }
    }
}

/// The next applied message. A dropped socket is reconnected from the last applied seq.
async fn next_applied(subscription: &mut Subscription) -> Result<Applied> {
    let mut reconnects = 0;
    loop {
        match subscription.next().await {
            Ok(applied) => return Ok(applied),
            Err(SubscriptionError::Closed | SubscriptionError::Read(_))
                if reconnects < MAX_RECONNECTS =>
            {
                reconnects += 1;
                tokio::time::sleep(Duration::from_millis(500 * u64::from(reconnects))).await;
                subscription.reconnect().await?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// A fresh subscription from the start, read until it holds `count` events.
async fn replay(api: &str, thread: &str, count: usize) -> Result<Vec<Envelope>> {
    let mut subscription = Subscription::connect(
        api,
        ThreadSync::new(thread.to_owned()),
        Some(DEV_TOKEN.to_owned()),
    )
    .await
    .context("subscribe for the replay")?;
    let mut events = Vec::new();
    let deadline = Instant::now() + WAIT;
    while events.len() < count {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| anyhow!("the replay stopped at {} of {count} events", events.len()))?;
        let applied = tokio::time::timeout(remaining, next_applied(&mut subscription))
            .await
            .map_err(|_| anyhow!("the replay stopped at {} of {count} events", events.len()))??;
        if let Applied::Event(envelope) = applied {
            events.push(*envelope);
        }
    }
    Ok(events)
}

// ---- the hub's HTTP routes ----------------------------------------------------------------------

/// `GET /v1/threads` until `thread` is listed; returns its row.
async fn find_thread(api: &str, thread: &str) -> Result<Value> {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + WAIT;
    loop {
        let body: Value = http
            .get(format!("{api}/threads"))
            .bearer_auth(DEV_TOKEN)
            .send()
            .await
            .context("GET /v1/threads")?
            .json()
            .await
            .context("threads answer")?;
        let found = body["threads"]
            .as_array()
            .and_then(|threads| threads.iter().find(|t| t["thread_id"] == thread).cloned());
        if let Some(row) = found {
            return Ok(row);
        }
        ensure!(
            Instant::now() < deadline,
            "{thread} is not in GET /v1/threads: {body}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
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
    answer["credential"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("no credential in {answer}"))
}
