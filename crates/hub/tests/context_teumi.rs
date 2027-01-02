//! Live suite for shared context (CTX-004): the real Teumi, started as the runner starts it, finds
//! what is kept for the task's repo through the hub's MCP server, and asks nobody first. A stand-in
//! plays its model, so no real key is read or used. Run with
//! `TEUMI_BIN=<a teumi binary> bash scripts/hub-test.sh context_teumi`; CI takes the release that
//! images/workspace/Dockerfile pins.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::cloud::{cloud_machine, event, send, task_token};
use common::tunnel::Runner;
use common::{authority, dev_credential, serial, unique};
use serde_json::{Value, json};

/// The tool as Teumi names it: `CONTEXT_SEARCH_TOOL` of crates/runner/src/harness/mod.rs, whose
/// table starts Teumi with these arguments.
const SEARCH: &str = "mcp__fleet__context_search";
const ARGS: [&str; 13] = [
    "acp",
    "--allow",
    "mcp__fleet__idea_read",
    "--allow",
    "mcp__fleet__idea_read_talk",
    "--allow",
    "mcp__fleet__idea_read_sketch",
    "--allow",
    "mcp__fleet__idea_suggest",
    "--allow",
    "mcp__fleet__idea_comment",
    "--allow",
    SEARCH,
];

const WAIT: Duration = Duration::from_secs(60);

/// Plays the model: calls the search once, then repeats what came back. Before that, it looks the
/// tool up when Teumi keeps it behind its own `tool_search`.
fn model_says(body: &Value) -> Value {
    let empty = Vec::new();
    let results: Vec<&Value> = body["messages"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect();
    let offered = body["tools"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .any(|tool| tool["function"]["name"] == SEARCH);
    let call = |name: &str, arguments: Value| {
        json!({ "role": "assistant", "content": null, "tool_calls": [{
            "id": format!("call-{}", results.len()), "type": "function",
            "function": { "name": name, "arguments": arguments.to_string() },
        }] })
    };
    let answer = results.last().map(|m| m["content"].to_string());
    let message = match answer {
        Some(text) if text.contains("\\\"entries\\\"") || results.len() > 1 => {
            json!({ "role": "assistant", "content": format!("Found: {text}") })
        }
        None if !offered => call("tool_search", json!({ "query": "context_search" })),
        _ => call(SEARCH, json!({ "query": "invoice" })),
    };
    let reason = if message["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    json!({
        "id": "x",
        "object": "chat.completion",
        "choices": [{ "index": 0, "message": message, "finish_reason": reason }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 1, "total_tokens": 11 },
    })
}

fn answer(stream: &TcpStream, asked: &Mutex<Vec<Value>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? <= 2 {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let says = model_says(&body).to_string();
    asked.lock().unwrap().push(body);
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{says}",
        says.len()
    )
}

/// The stand-in's address, and what it was asked.
fn model() -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the model");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    let asked = Arc::<Mutex<Vec<Value>>>::default();
    let log = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                let _ = answer(&stream, &log);
            });
        }
    });
    (address, asked)
}

/// A running `teumi acp`, spoken to over its pipes.
struct Teumi {
    child: Child,
    lines: Receiver<Value>,
    home: PathBuf,
    next: u64,
    /// All it said that answered nothing.
    said: Vec<Value>,
}

impl Teumi {
    fn start(model: &str) -> Self {
        let bin = std::env::var_os("TEUMI_BIN").expect("TEUMI_BIN names a teumi binary");
        let home = std::env::temp_dir().join(unique("teumi", "ctx"));
        std::fs::create_dir_all(home.join(".config/teumi")).expect("make its home");
        std::fs::create_dir_all(home.join("site")).expect("make the project");
        // One model, not a pair.
        std::fs::write(
            home.join(".config/teumi/config.toml"),
            "[pair]\nenabled = false\n",
        )
        .expect("write its config");
        let mut child = Command::new(bin)
            .args(ARGS)
            // Nothing of the machine's own: no real key can be read or used.
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("ZAI_API_KEY", "made-up")
            .env("ZAI_BASE_URL", model)
            .current_dir(home.join("site"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start teumi");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        let (tell, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let Ok(value) = serde_json::from_str(&line) else {
                    continue;
                };
                if tell.send(value).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            home,
            next: 0,
            said: Vec::new(),
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{request}").expect("write to teumi");
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let said = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|e| panic!("no answer to {method} ({e}): {:?}", self.said));
            // A question of its own, such as a permission, has a method too.
            if said["id"] == id && said.get("method").is_none() {
                assert!(said.get("error").is_none(), "{method}: {said}");
                return said["result"].clone();
            }
            assert_ne!(
                said["method"], "session/request_permission",
                "it asked a person before a search: {said}"
            );
            self.said.push(said);
        }
    }
}

impl Drop for Teumi {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn teumi_finds_what_is_kept_for_its_repo_and_asks_nobody() {
    let _guard = serial();
    let machine = cloud_machine("Acme/Site");
    let entry = json!({ "kind": "decision", "title": "One price table", "body": "The page and the invoice read it.", "project": "acme/site" });
    send("POST", "/v1/context", entry, 201);
    let _runner = Runner::first(&machine, &dev_credential(&machine));
    let made = send(
        "POST",
        "/v1/threads",
        json!({
            "machine_id": machine,
            // Not "teumi": the hub starts that one only where a sign-in for it is.
            "agent": "claude",
            "workspace": { "path": "/workspace/site" },
            "permission_mode": "default",
            "prompt": {
                "task_id": "tk_1",
                "message_id": "msg_1",
                "parts": [{ "type": "text", "text": "Fix the invoice." }],
            },
        }),
        201,
    );
    let thread = made["thread_id"].as_str().expect("thread_id");
    let started = json!({ "type": "RunStarted", "reason": "prompt" });
    event(thread, "tk_1", started);
    let token = task_token(thread, "tk_1");

    let (address, asked) = model();
    let mut teumi = Teumi::start(&address);
    let hello = teumi.ask("initialize", json!({ "protocolVersion": 1 }));
    // Without this the runner hands it no server (harness/mcp.rs `with_fleet_server`).
    assert_eq!(
        hello["agentCapabilities"]["mcpCapabilities"]["http"], true,
        "{hello}"
    );
    let session = teumi.ask(
        "session/new",
        json!({
            "cwd": teumi.home.join("site"),
            "mcpServers": [{
                "type": "http",
                "name": "fleet",
                "url": format!("http://{}/mcp/fleet", authority()),
                "headers": [{ "name": "Authorization", "value": format!("Bearer {token}") }],
            }],
        }),
    );
    let session = session["sessionId"].clone();
    let prompt = json!([{ "type": "text", "text": "Fix the invoice." }]);
    let end = teumi.ask(
        "session/prompt",
        json!({ "sessionId": session, "prompt": prompt }),
    );
    assert_eq!(end["stopReason"], "end_turn", "{end}");
    teumi.ask("session/close", json!({ "sessionId": session }));

    // The entry reached its model, and the person.
    let asked = asked.lock().unwrap();
    let last = &asked.last().expect("the model was asked")["messages"];
    let found = last.as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|m| m["role"] == "tool" && m["content"].to_string().contains("One price table"))
    });
    assert!(found, "{last}");
    let shown = Value::from(teumi.said.clone()).to_string();
    assert!(shown.contains("One price table"), "{shown}");
}
