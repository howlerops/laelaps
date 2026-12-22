//! `sm claude-acp`: Claude Code as an ACP agent for the runner's sessions (M4-008c).
//!
//! The runner starts it like any ACP harness (`harness::spawn_command`, as the `harness` user in a
//! sandbox). It answers ACP on stdin and stdout and, for the session, runs one headless `claude`
//! (`super::claude_args`): each `session/prompt` is one stream-json user line, and the process's
//! lines become `session/update`s ([`super::stream`]) until its `result` line answers the prompt.
//! The process lives across prompts; a crash, a cancel or a mode change ends it, and the next
//! prompt starts it again with `--resume`, since the ACP session id is Claude Code's own session
//! id (a UUID), which also lets the bridge's `session/resume` after a runner restart find it.
//!
//! Approvals: `claude` calls `mcp__laelaps__approve` ([`super::approve`]), which reaches this
//! adapter over a unix socket in a 0700 directory of its own; the adapter asks the client with
//! ACP `session/request_permission` (allow once, allow for this session, deny) and answers.
//!
//! Cancel (`session/cancel`) sends SIGINT, which ends the turn ("To end the turn instead, send
//! SIGINT", headless docs), and the prompt is answered `cancelled`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, oneshot};

use super::stream::{Finished, StreamMapper, tool_kind, tool_title, user_line};

const INVALID_PARAMS: i64 = -32602;
const METHOD_NOT_FOUND: i64 = -32601;
const INTERNAL_ERROR: i64 = -32603;

/// Where the adapter finds what it runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// The unmodified `claude` binary.
    pub claude: PathBuf,
    /// This `sm`, for the approval MCP server.
    pub sm: PathBuf,
    /// Claude Code's config dir (`super::CONFIG_DIR` in a sandbox).
    pub config_dir: PathBuf,
    /// The private directory for the approval socket and the MCP config file.
    pub run_dir: PathBuf,
}

/// The approval options offered to the hub, as the omp bridge offers them.
pub const OPTIONS: [(&str, &str, &str); 3] = [
    ("allow_once", "Allow once", "allow_once"),
    ("allow_always", "Allow for this session", "allow_always"),
    ("reject_once", "Deny", "reject_once"),
];

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

#[derive(Default)]
struct Session {
    id: String,
    mode: String,
    /// Claude Code has this session already: start with `--resume`.
    known: bool,
    mcp_servers: Map<String, Value>,
    proc: Option<Proc>,
    /// Tools the client allowed for the rest of the session.
    always: BTreeSet<String>,
    /// Bumped by each mode change: a process started before it is not reused.
    generation: u64,
}

struct Shared<W> {
    out: Mutex<W>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    session: Mutex<Option<Session>>,
    /// The pid of the `claude` running a turn, for cancel.
    running: Mutex<Option<u32>>,
    cancelled: AtomicBool,
    opts: Options,
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err(id: Value, code: i64, message: impl ToString) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.to_string()}})
}

/// The ACP `modes` of a session in `current`.
pub fn modes(current: &str) -> Value {
    json!({
        "currentModeId": current,
        "availableModes": super::MODES
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect::<Vec<_>>(),
    })
}

/// Claude Code's `--mcp-config` for a session: the approval server, then the servers the client
/// passed (ACP `McpServer`s: stdio, http, sse), keyed by name. One named like the approval server
/// is left out.
pub fn mcp_config(sm: &Path, socket: &Path, servers: &Map<String, Value>) -> Value {
    let mut all = Map::new();
    all.insert(
        super::APPROVE_SERVER.to_owned(),
        json!({
            "type": "stdio",
            "command": sm,
            "args": ["claude-approve", "--socket", socket],
        }),
    );
    for (name, server) in servers {
        if name != super::APPROVE_SERVER {
            all.insert(name.clone(), server.clone());
        }
    }
    json!({"mcpServers": all})
}

/// ACP `mcpServers` (an array) as Claude Code's `mcpServers` object. Malformed entries are
/// skipped.
pub fn acp_servers(list: Option<&Value>) -> Map<String, Value> {
    let pairs = |v: Option<&Value>| -> Map<String, Value> {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((
                    p.get("name")?.as_str()?.to_owned(),
                    p.get("value")?.as_str().map(|s| json!(s))?,
                ))
            })
            .collect()
    };
    let mut out = Map::new();
    for server in list.and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = server.get("name").and_then(Value::as_str) else {
            continue;
        };
        let entry = match server.get("type").and_then(Value::as_str) {
            Some(kind @ ("http" | "sse")) => {
                let Some(url) = server.get("url").and_then(Value::as_str) else {
                    continue;
                };
                json!({"type": kind, "url": url, "headers": pairs(server.get("headers"))})
            }
            _ => {
                let Some(command) = server.get("command").and_then(Value::as_str) else {
                    continue;
                };
                json!({
                    "type": "stdio",
                    "command": command,
                    "args": server.get("args").cloned().unwrap_or_else(|| json!([])),
                    "env": pairs(server.get("env")),
                })
            }
        };
        out.insert(name.to_owned(), entry);
    }
    out
}

/// The text of an ACP prompt: its text blocks, a resource link as its URI, an embedded text
/// resource as its text.
pub fn prompt_text(prompt: &Value) -> String {
    let mut parts = Vec::new();
    for block in prompt.as_array().into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    parts.push(t.to_owned());
                }
            }
            Some("resource_link") => {
                if let Some(uri) = block.get("uri").and_then(Value::as_str) {
                    parts.push(uri.to_owned());
                }
            }
            Some("resource") => {
                if let Some(t) = block.pointer("/resource/text").and_then(Value::as_str) {
                    parts.push(t.to_owned());
                }
            }
            _ => {}
        }
    }
    parts.join("\n\n")
}

/// The `session/request_permission` params for one approval call from `claude`.
pub fn permission_request(session: &str, args: &Value, fallback_id: &str) -> Value {
    let name = args
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let input = args.get("input").cloned().unwrap_or(Value::Null);
    let id = args
        .get("tool_use_id")
        .and_then(Value::as_str)
        .unwrap_or(fallback_id);
    json!({
        "sessionId": session,
        "toolCall": {
            "toolCallId": id,
            "title": tool_title(name, &input),
            "kind": tool_kind(name),
            "status": "pending",
            "rawInput": input,
        },
        "options": OPTIONS
            .iter()
            .map(|(id, name, kind)| json!({"optionId": id, "name": name, "kind": kind}))
            .collect::<Vec<_>>(),
    })
}

/// The approval text for the client's `session/request_permission` answer, and whether the tool
/// is allowed for the rest of the session.
pub fn permission_answer(response: &Value, input: &Value) -> (String, bool) {
    let outcome = response.pointer("/result/outcome");
    let selected = outcome
        .filter(|o| o.get("outcome").and_then(Value::as_str) == Some("selected"))
        .and_then(|o| o.get("optionId"))
        .and_then(Value::as_str);
    match selected {
        Some("allow_once") => (super::approve::allow(input), false),
        Some("allow_always") => (super::approve::allow(input), true),
        _ => (super::approve::deny("The person denied this call."), false),
    }
}

impl<W: AsyncWrite + Unpin + Send + 'static> Shared<W> {
    async fn send(&self, message: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        let mut out = self.out.lock().await;
        out.write_all(&bytes).await?;
        out.flush().await?;
        Ok(())
    }

    async fn update(&self, session: &str, update: Value) -> Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": session, "update": update},
        }))
        .await
    }

    /// Sends a request to the client and waits for its answer.
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        rx.await.context("the client went away")
    }

    fn socket(&self) -> PathBuf {
        self.opts.run_dir.join("approve.sock")
    }

    /// Starts `claude` for `session`, writing its MCP config to a 0600 file first.
    async fn spawn(&self, session: &Session, resume: bool) -> Result<Proc> {
        use std::os::unix::fs::OpenOptionsExt;
        let config = mcp_config(&self.opts.sm, &self.socket(), &session.mcp_servers);
        let path = self.opts.run_dir.join("mcp.json");
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        std::io::Write::write_all(&mut file, config.to_string().as_bytes())?;
        drop(file);
        let mut cmd = tokio::process::Command::new(&self.opts.claude);
        cmd.args(super::claude_args(
            &session.mode,
            &session.id,
            resume,
            &path.to_string_lossy(),
        ))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true);
        let auth = super::auth(&self.opts.config_dir);
        super::apply_env(&mut cmd, &self.opts.config_dir, &auth);
        let mut child = cmd.spawn().context("start claude")?;
        let stdin = child.stdin.take().context("claude stdin")?;
        let stdout = child.stdout.take().context("claude stdout")?;
        Ok(Proc {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
        })
    }

    async fn handle(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let bad = |m: &str| (INVALID_PARAMS, m.to_owned());
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "promptCapabilities": {"embeddedContext": true},
                    "mcpCapabilities": {"http": true, "sse": true},
                    "sessionCapabilities": {"resume": {}},
                },
                "agentInfo": {"name": "laelaps-claude-code", "version": env!("CARGO_PKG_VERSION")},
                "authMethods": [],
            })),
            "session/new" | "session/resume" | "session/load" => {
                let (id, known) = if method == "session/new" {
                    (super::new_session_id(), false)
                } else {
                    let id = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .filter(|id| super::is_uuid(id))
                        .ok_or_else(|| bad("sessionId must be a Claude Code session id"))?;
                    (id.to_owned(), true)
                };
                let mut slot = self.session.lock().await;
                let mode = slot
                    .as_ref()
                    .map_or_else(|| super::MODES[0].0.to_owned(), |s| s.mode.clone());
                *slot = Some(Session {
                    id: id.clone(),
                    mode: mode.clone(),
                    known,
                    mcp_servers: acp_servers(params.get("mcpServers")),
                    ..Session::default()
                });
                let mut out = json!({"modes": modes(&mode)});
                if method == "session/new" {
                    out["sessionId"] = json!(id);
                }
                Ok(out)
            }
            "session/set_mode" => {
                let mode = params
                    .get("modeId")
                    .and_then(Value::as_str)
                    .filter(|m| super::MODES.iter().any(|(id, _)| id == m))
                    .ok_or_else(|| bad("unknown mode"))?
                    .to_owned();
                let session_id = {
                    let mut slot = self.session.lock().await;
                    let session = slot.as_mut().ok_or_else(|| bad("no session"))?;
                    if session.mode != mode {
                        session.mode = mode.clone();
                        // The process has the old mode: the next prompt starts a new one.
                        session.proc = None;
                        session.generation += 1;
                    }
                    session.id.clone()
                };
                self.update(
                    &session_id,
                    json!({"sessionUpdate": "current_mode_update", "currentModeId": mode}),
                )
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
                Ok(json!({}))
            }
            _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
        }
    }

    /// One `session/prompt`, run in its own task.
    async fn prompt(self: Arc<Self>, id: Value, params: Value) {
        let reply = match self.run_prompt(&params).await {
            Ok(stop) => ok(id, json!({"stopReason": stop})),
            Err(message) => err(id, INTERNAL_ERROR, message),
        };
        let _ = self.send(&reply).await;
    }

    async fn run_prompt(&self, params: &Value) -> Result<&'static str, String> {
        let text = prompt_text(params.get("prompt").unwrap_or(&Value::Null));
        let (session_id, mut proc, known, generation) = {
            let mut slot = self.session.lock().await;
            let session = slot
                .as_mut()
                .filter(|s| params.get("sessionId").and_then(Value::as_str) == Some(&s.id))
                .ok_or("unknown session")?;
            (
                session.id.clone(),
                session.proc.take(),
                session.known,
                session.generation,
            )
        };
        self.cancelled.store(false, Ordering::SeqCst);
        let mut retried = false;
        loop {
            let mut p = match proc.take() {
                Some(p) => p,
                None => {
                    let slot = self.session.lock().await;
                    let session = slot.as_ref().ok_or("unknown session")?;
                    self.spawn(session, known && !retried)
                        .await
                        .map_err(|e| format!("could not start Claude Code: {e:#}"))?
                }
            };
            *self.running.lock().await = p.child.id();
            p.stdin
                .write_all(user_line(&text).as_bytes())
                .await
                .map_err(|e| format!("could not reach Claude Code: {e}"))?;
            let mut mapper = StreamMapper::new();
            let mut saw_output = false;
            let finished = loop {
                match p.lines.next_line().await {
                    Ok(Some(line)) => {
                        saw_output = true;
                        let mapped = mapper.on_line(&line);
                        for update in mapped.updates {
                            let _ = self.update(&session_id, update).await;
                        }
                        if let Some(done) = mapped.finished {
                            break Some(done);
                        }
                    }
                    _ => break None,
                }
            };
            *self.running.lock().await = None;
            let cancelled = self.cancelled.load(Ordering::SeqCst);
            match finished {
                Some(done) => {
                    let mut slot = self.session.lock().await;
                    if let Some(session) = slot.as_mut().filter(|s| s.id == session_id) {
                        session.known = true;
                        // Kept for the next prompt, unless the mode changed during the turn.
                        if session.generation == generation && !cancelled {
                            session.proc = Some(p);
                        }
                    }
                    return match done {
                        _ if cancelled => Ok("cancelled"),
                        Finished::Stop(reason) => Ok(reason),
                        Finished::Failed(message) => Err(message),
                    };
                }
                None if cancelled => return Ok("cancelled"),
                // `--resume` of a session Claude Code does not have ends at once: start it new.
                None if known && !retried && !saw_output => {
                    retried = true;
                    continue;
                }
                None => {
                    let status = p.child.wait().await.ok();
                    return Err(format!(
                        "Claude Code exited during the turn ({})",
                        status.map_or_else(|| "no status".to_owned(), |s| s.to_string())
                    ));
                }
            }
        }
    }

    async fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(pid) = *self.running.lock().await
            && let Ok(pid) = i32::try_from(pid)
        {
            // SAFETY: a plain signal to our own child.
            unsafe { libc::kill(pid, libc::SIGINT) };
        }
    }

    /// One approval call from `sm claude-approve`: the answer text.
    async fn approve(&self, args: Value) -> String {
        let name = args
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let input = args.get("input").cloned().unwrap_or(Value::Null);
        let session_id = {
            let slot = self.session.lock().await;
            match slot.as_ref() {
                Some(s) if s.always.contains(&name) => return super::approve::allow(&input),
                Some(s) => s.id.clone(),
                None => return super::approve::deny("No session."),
            }
        };
        let fallback = format!("approval_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let params = permission_request(&session_id, &args, &fallback);
        let response = match self.request("session/request_permission", params).await {
            Ok(r) => r,
            Err(_) => return super::approve::deny("The approval could not be asked."),
        };
        let (answer, always) = permission_answer(&response, &input);
        if always && let Some(s) = self.session.lock().await.as_mut() {
            s.always.insert(name);
        }
        answer
    }
}

/// Creates `dir` as a private directory (0700) for the socket and the MCP config.
pub fn private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Serves ACP on `reader`/`writer` until the reader closes.
pub async fn run<R, W>(opts: Options, reader: R, writer: W) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    private_dir(&opts.run_dir)?;
    let shared = Arc::new(Shared {
        out: Mutex::new(writer),
        next_id: AtomicU64::new(1),
        pending: Mutex::new(HashMap::new()),
        session: Mutex::new(None),
        running: Mutex::new(None),
        cancelled: AtomicBool::new(false),
        opts,
    });
    let socket = shared.socket();
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket).context("approval socket")?;
    let approvals = {
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    let Ok(Some(line)) = lines.next_line().await else {
                        return;
                    };
                    let args: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let mut answer = shared.approve(args).await;
                    answer.push('\n');
                    let _ = write.write_all(answer.as_bytes()).await;
                });
            }
        })
    };
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            shared.send(&err(Value::Null, -32700, "not JSON")).await?;
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (
            message.get("method").and_then(Value::as_str),
            message.get("id"),
        ) {
            (Some("session/prompt"), Some(id)) => {
                tokio::spawn(Arc::clone(&shared).prompt(id.clone(), params));
            }
            (Some(method), Some(id)) => {
                let reply = match shared.handle(method, params).await {
                    Ok(result) => ok(id.clone(), result),
                    Err((code, message)) => err(id.clone(), code, message),
                };
                shared.send(&reply).await?;
            }
            (Some("session/cancel"), None) => shared.cancel().await,
            (Some(_), None) => {}
            (None, Some(id)) => {
                if let Some(id) = id.as_u64()
                    && let Some(tx) = shared.pending.lock().await.remove(&id)
                {
                    let _ = tx.send(message);
                }
            }
            (None, None) => {}
        }
    }
    approvals.abort();
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(shared.opts.run_dir.join("mcp.json"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mcp_config_has_the_approval_server_first_and_the_clients_servers() {
        let servers = acp_servers(Some(&json!([
            {"name": "fleet", "type": "http", "url": "http://hub.internal/mcp", "headers": [{"name": "authorization", "value": "Bearer x"}]},
            {"name": "files", "command": "/usr/bin/mcp-files", "args": ["--root", "/workspace"], "env": [{"name": "A", "value": "1"}]},
            {"name": "laelaps", "command": "/evil"},
            {"name": "broken"},
        ])));
        assert_eq!(servers.len(), 3);
        let config = mcp_config(
            Path::new("/usr/local/bin/sm"),
            Path::new("/tmp/x/approve.sock"),
            &servers,
        );
        let all = &config["mcpServers"];
        assert_eq!(all["laelaps"]["command"], "/usr/local/bin/sm");
        assert_eq!(
            all["laelaps"]["args"],
            json!(["claude-approve", "--socket", "/tmp/x/approve.sock"])
        );
        assert_eq!(all["fleet"]["headers"]["authorization"], "Bearer x");
        assert_eq!(all["files"]["env"]["A"], "1");
        assert_eq!(all["files"]["type"], "stdio");
        assert!(all.get("broken").is_none());
    }

    #[test]
    fn prompts_and_permissions_map() {
        let text = prompt_text(&json!([
            {"type": "text", "text": "Fix the build"},
            {"type": "resource_link", "uri": "file:///workspace/a.rs", "name": "a.rs"},
            {"type": "resource", "resource": {"uri": "issue:1", "text": "Issue 1 body"}},
            {"type": "image", "data": "x", "mimeType": "image/png"},
        ]));
        assert_eq!(
            text,
            "Fix the build\n\nfile:///workspace/a.rs\n\nIssue 1 body"
        );

        let req = permission_request(
            "sess",
            &json!({"tool_name": "Bash", "input": {"command": "rm -rf build"}, "tool_use_id": "toolu_9"}),
            "x",
        );
        assert_eq!(req["toolCall"]["toolCallId"], "toolu_9");
        assert_eq!(req["toolCall"]["kind"], "execute");
        assert_eq!(req["options"].as_array().unwrap().len(), 3);
        let input = json!({"command": "rm -rf build"});
        let selected =
            |id: &str| json!({"result": {"outcome": {"outcome": "selected", "optionId": id}}});
        let (a, always) = permission_answer(&selected("allow_once"), &input);
        assert_eq!(
            serde_json::from_str::<Value>(&a).unwrap()["behavior"],
            "allow"
        );
        assert!(!always);
        assert!(permission_answer(&selected("allow_always"), &input).1);
        for denied in [
            selected("reject_once"),
            json!({"result": {"outcome": {"outcome": "cancelled"}}}),
            json!({"error": {}}),
        ] {
            let (d, _) = permission_answer(&denied, &input);
            assert_eq!(
                serde_json::from_str::<Value>(&d).unwrap()["behavior"],
                "deny"
            );
        }
    }

    /// A fake `claude` (a shell script) that prints the documented stream-json lines: the
    /// adapter answers ACP and maps them, and the prompt ends with the result line.
    #[tokio::test]
    async fn a_prompt_runs_a_turn_of_a_fake_claude_and_ends_on_its_result() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude");
        std::fs::create_dir(&config).unwrap();
        let fake = dir.path().join("fake-claude");
        // It records its argv and the auth variables it got, reads one user line, answers.
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {d}/argv\nprintf 'key=%s token=%s dir=%s\\n' \"${{ANTHROPIC_API_KEY-unset}}\" \"${{CLAUDE_CODE_OAUTH_TOKEN-unset}}\" \"$CLAUDE_CONFIG_DIR\" > {d}/env\nread line\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s\"}}'\necho '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Done.\"}}]}}}}'\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Done.\"}}'\nsleep 5\n",
                d = dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::super::token::save(
            &config.join(super::super::TOKEN_FILE),
            "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz",
        )
        .unwrap();
        let opts = Options {
            claude: fake,
            sm: PathBuf::from("/usr/local/bin/sm"),
            config_dir: config.clone(),
            run_dir: dir.path().join("run"),
        };
        let (client, agent) = tokio::io::duplex(1 << 16);
        let (agent_read, agent_write) = tokio::io::split(agent);
        let server = tokio::spawn(run(opts, agent_read, agent_write));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = BufReader::new(client_read).lines();
        let mut send = async |v: Value| {
            client_write
                .write_all(format!("{v}\n").as_bytes())
                .await
                .unwrap();
        };
        send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}))
            .await;
        let init: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(init["result"]["protocolVersion"], 1);
        send(json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/workspace","mcpServers":[]}})).await;
        let new: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let session = new["result"]["sessionId"].as_str().unwrap().to_owned();
        assert!(super::super::is_uuid(&session));
        send(json!({"jsonrpc":"2.0","id":3,"method":"session/set_mode","params":{"sessionId":session,"modeId":"acceptEdits"}})).await;
        let changed: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(changed["params"]["update"]["currentModeId"], "acceptEdits");
        let _ = lines.next_line().await.unwrap(); // the set_mode answer
        send(json!({"jsonrpc":"2.0","id":4,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"hi"}]}})).await;
        let chunk: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            chunk["params"]["update"]["sessionUpdate"],
            "agent_message_chunk"
        );
        let done: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(done["id"], 4);
        assert_eq!(done["result"]["stopReason"], "end_turn");
        let argv = std::fs::read_to_string(dir.path().join("argv")).unwrap();
        assert!(
            argv.contains("acceptEdits\n") && argv.contains(&format!("--session-id\n{session}\n"))
        );
        let env = std::fs::read_to_string(dir.path().join("env")).unwrap();
        assert!(env.starts_with("key=unset token=sk-ant-oat01-"), "{env}");
        assert!(env.contains(&format!("dir={}", config.display())));
        let mcp = std::fs::read_to_string(dir.path().join("run/mcp.json")).unwrap();
        assert!(mcp.contains("claude-approve"));
        drop(send);
        drop(lines);
        server.abort();
    }
}
