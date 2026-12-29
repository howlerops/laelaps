//! Live suite for an agent's tools in the cloud (Dec 29: the first real "Show me a sketch" there
//! found none): the runner as a cloud workspace runs it (`sm --host sandbox`, its hub at
//! `http://hub.internal`), the Teumi that workspaces have, and a real hub. Only the model is played
//! (docs/MOCK_SCRIPT.md in Teumi): it looks for its tools and calls them, and what they answer is what
//! the hub says. Needs the parts of a workspace that a test machine lacks, so run it with
//! `TEUMI_BIN=<a teumi binary> bash scripts/cloud-tools-test.sh`.
//!
//! The same parts play a task whose person changes how it works and says one more thing while it goes
//! on (TASK-002, TASK-003).

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::cloud::{send, sql};
use common::{authority, dev_credential, http, serial, unique};
use hub::workspace_do::credential::sandbox_machine_id;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(90);
const SKETCH: &str = "<!doctype html><title>Moon</title><button>Go</button>";

fn var(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is unset: run it with scripts/cloud-tools-test.sh"))
}

/// Asks the hub until `done` holds of its answer.
fn wait(path: &str, runner: &Runner, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let reply = http("GET", path, true, None, None);
        assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);
        let answer = reply.json();
        if done(&answer) {
            return answer;
        }
        assert!(
            Instant::now() < deadline,
            "{path} still says {answer}\n---- the runner\n{}",
            std::fs::read_to_string(&runner.log).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// `sm --host sandbox`, as images/workspace/start-runner.sh starts it.
struct Runner {
    child: Child,
    log: PathBuf,
}

impl Runner {
    fn start(dir: &Path, machine: &str, credential: &str, script: &Path) -> Self {
        let log = dir.join("runner.log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .expect("open its log");
        let port = authority().rsplit(':').next().expect("port").to_owned();
        let child = Command::new(var("SM_BIN"))
            .args(["--host", "sandbox"])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", var("TEUMI_DIR")))
            .env("HOME", dir)
            .env("SM_STATE_DIR", dir.join("state"))
            .env("SM_WORKSPACE", "/workspace")
            .env("SM_HUB_URL", format!("http://hub.internal:{port}"))
            .env("SM_MACHINE_ID", machine)
            .env("SM_MACHINE_CREDENTIAL", credential)
            .env("SM_TEST_MODEL", "1")
            .env("TEUMI_MOCK_SCRIPT", script)
            .stdin(Stdio::null())
            .stdout(out.try_clone().expect("its log"))
            .stderr(out)
            .spawn()
            .expect("start the runner");
        Self { child, log }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The machine of a workspace of the dev user's own. Nothing runs workspaces here. `more` is SQL that
/// names the workspace as `:id`.
fn own_workspace(name: &str, more: &str) -> String {
    // The first machine of the dev org makes the org's row too.
    send(
        "POST",
        "/v1/machines",
        json!({ "name": unique("mch", "x") }),
        201,
    );
    let workspace = unique("ws", "own");
    let machine = sandbox_machine_id("org_dev", &workspace);
    sql(&format!(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, run_state) VALUES \
         ('{workspace}', 'org_dev', '{name}', 'cloud', 'usr_dev', 'running'); \
         INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES ('{machine}', \
         'org_dev', 'sandbox', 'sandbox', '{hash}'); {more}",
        hash = "0".repeat(64),
        more = more.replace(":id", &workspace),
    ));
    machine
}

/// The dev user's workspace for ideas, as a first question makes it.
fn ideas_workspace() -> String {
    own_workspace(
        "Ideas",
        "INSERT INTO idea_clouds (org_id, user_id, workspace_id) VALUES ('org_dev', 'usr_dev', ':id');",
    )
}

#[test]
fn teumi_in_the_cloud_has_the_ideas_tools_at_its_first_question_and_after_a_sleep() {
    let _one = serial();
    let machine = ideas_workspace();
    let credential = dev_credential(&machine);
    let idea = send(
        "POST",
        "/v1/ideas",
        json!({ "title": "Moon", "body": "A trip to the moon." }),
        201,
    );
    let id = idea["id"].as_str().expect("id").to_owned();

    let dir = PathBuf::from(var("CLOUD_TEST_DIR"));
    let script = dir.join("script.json");
    // It looks for its tools as the words that come with a question say. Without them, or without the
    // wait for a server that still connects, the first `expect` ends the run.
    let find = json!({ "tool": "tool_search", "args": { "query": "fleet idea", "limit": 10 },
        "expect": ["mcp__fleet__idea_save_sketch", "mcp__fleet__idea_save_page"] });
    let runs = json!({ "runs": [
        { "prompt": "Let me see the trip", "turns": [
            { "calls": [find] },
            { "calls": [{ "tool": "mcp__fleet__idea_read", "args": {},
                "expect": ["A trip to the moon."] }] },
            { "calls": [{ "tool": "mcp__fleet__idea_save_sketch",
                "args": { "title": "The trip", "html": SKETCH } }] },
            { "text": "There it is." },
        ]},
        { "prompt": "Say that it takes three days", "turns": [
            { "calls": [find] },
            { "calls": [{ "tool": "mcp__fleet__idea_read", "args": {},
                "expect": ["A trip to the moon."] }] },
            { "calls": [{ "tool": "mcp__fleet__idea_save_page",
                "args": { "base": 1, "body": "A trip to the moon, in three days." } }] },
            { "text": "It says so now." },
        ]},
    ]});
    std::fs::write(&script, runs.to_string()).expect("write the script");

    let ask = |question: &str| {
        let body = json!({ "text": question, "machine_id": "cloud" });
        let key = unique("idk", "ask");
        let path = format!("/v1/ideas/{id}/ask");
        let reply = http("POST", &path, true, Some(&key), Some(&body));
        assert!(reply.status < 300, "ask: {} {}", reply.status, reply.body);
        reply.json()["thread_id"]
            .as_str()
            .expect("thread")
            .to_owned()
    };

    let runner = Runner::start(&dir, &machine, &credential, &script);
    let first = ask("Let me see the trip");
    let sketches = wait(&format!("/v1/ideas/{id}/sketches"), &runner, |all| {
        all.to_string().contains("The trip")
    });
    assert!(sketches.to_string().contains("The trip"));

    // Asleep and awake again: another runner with the state of the first, and the same conversation.
    drop(runner);
    let runner = Runner::start(&dir, &machine, &credential, &script);
    assert_eq!(
        ask("Say that it takes three days"),
        first,
        "one conversation"
    );
    let page = wait(&format!("/v1/ideas/{id}"), &runner, |idea| {
        idea["version"] == 2
    });
    assert_eq!(page["body"], "A trip to the moon, in three days.");
}

/// Everything the thread's log holds, oldest first.
fn events(thread: &str) -> Vec<Value> {
    let reply = http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    );
    assert_eq!(reply.status, 200, "export: {}", reply.body);
    let lines = reply.body.lines().filter(|line| !line.trim().is_empty());
    lines
        .map(|line| serde_json::from_str(line).expect("an event"))
        .collect()
}

#[test]
fn a_task_in_the_cloud_takes_another_mode_and_a_message_while_it_works() {
    let _one = serial();
    let machine = own_workspace("Long work", "");
    let credential = dev_credential(&machine);
    let dir = PathBuf::from(var("CLOUD_TEST_DIR")).join("mid-task");
    std::fs::create_dir_all(&dir).expect("its directory");
    let script = dir.join("script.json");
    let work = |step: &str| {
        json!({ "calls": [{ "tool": "bash", "expect": ["waited"],
        "args": { "command": format!("touch /workspace/{step}.started; sleep 5; echo waited") } }] })
    };
    let write = |name: &str| {
        json!({ "calls": [{ "tool": "write", "expect": ["wrote"],
        "args": { "path": format!("/workspace/{name}"), "content": "x\n", "overwrite": true } }] })
    };
    let runs = json!({ "runs": [
        { "prompt": "Do the long work", "turns": [
            work("first"), write("first.txt"), work("second"), write("second.txt"),
            { "text": "Both are there." } ] },
    ]});
    std::fs::write(&script, runs.to_string()).expect("write the script");
    for name in ["first.started", "first.txt", "second.started", "second.txt"] {
        let _ = std::fs::remove_file(Path::new("/workspace").join(name));
    }

    let runner = Runner::start(&dir, &machine, &credential, &script);
    wait("/v1/machines", &runner, |all| {
        let mut all = all["machines"].as_array().into_iter().flatten();
        all.any(|m| m["machine_id"] == json!(machine) && m["presence"]["state"] == "online")
    });
    let made = send(
        "POST",
        "/v1/threads",
        json!({ "machine_id": machine, "agent": "teumi", "permission_mode": "bypassPermissions",
            "title": "Long work", "workspace": { "path": "/workspace", "spawn": "same_dir" },
            "prompt": { "parts": [{ "type": "text", "text": "Do the long work" }] } }),
        201,
    );
    let thread = made["thread_id"].as_str().expect("thread").to_owned();
    let path = format!("/v1/threads/{thread}");
    let began = |name: &str| {
        wait(&path, &runner, |_| {
            Path::new("/workspace").join(name).exists()
        })
    };
    let session = began("first.started")["states"]["session"].clone();
    if !session.to_string().contains("\"effort\"") {
        eprintln!("this teumi is from before it took changes in the middle of a task: skipping");
        return;
    }
    assert_eq!(session["current_mode_id"], "bypassPermissions");

    // While its first command runs: it is to ask from here on, and to think less.
    let set = |body: Value| send("POST", &format!("{path}/session"), body, 202);
    set(json!({ "mode_id": "default" }));
    set(json!({ "config": { "id": "effort", "value": "low" } }));
    let asked = |found: &str| {
        wait(&path, &runner, |_| {
            let log = events(&thread);
            let asks = |e: &&Value| e["event"]["type"] == "Interrupt";
            log.iter()
                .filter(asks)
                .any(|e| e.to_string().contains(found))
        });
        let log = events(&thread);
        let ask = log.iter().rfind(|e| e["event"]["type"] == "Interrupt");
        ask.expect("a question")["event"].clone()
    };
    let question = asked("first.txt");
    assert!(!Path::new("/workspace/first.txt").exists(), "asked first");
    let states = wait(&path, &runner, |t| {
        t["states"]["session"]["config_options"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|o| o["id"] == "effort" && o["currentValue"] == "low")
    });
    assert_eq!(states["states"]["session"]["current_mode_id"], "default");

    // Without questions again, told while one waits; then its yes.
    set(json!({ "mode_id": "bypassPermissions" }));
    let id = question["interrupt_id"].as_str().expect("id");
    let options = question["options"].as_array().expect("options");
    let yes = options.iter().find(|o| o["kind"] == "allow_once");
    let option = yes.expect("a yes")["option_id"].clone();
    send(
        "POST",
        &format!("{path}/interrupts/{id}"),
        json!({ "outcome": { "type": "selected", "option_id": option } }),
        200,
    );
    began("second.started");

    // One more message while it works: it leaves the queue when the agent has it, and starts nothing.
    let said = send(
        "POST",
        &format!("{path}/prompts"),
        json!({ "task_id": unique("tk", "note"), "message_id": "msg_note", "now": true,
            "parts": [{ "type": "text", "text": "Use tabs" }] }),
        202,
    );
    assert_eq!(said["sending"], true, "{said}");
    wait(&path, &runner, |_| {
        let log = events(&thread);
        log.iter().any(|e| {
            e["event"]["type"] == "RunFinished" && e["event"]["outcome"]["type"] == "success"
        })
    });
    assert!(Path::new("/workspace/second.txt").exists());
    // Longer than a waiting message would take to start a turn of its own.
    std::thread::sleep(Duration::from_secs(2));
    let log = events(&thread);
    let of = |kind: &str| log.iter().filter(|e| e["event"]["type"] == kind).count();
    let place = |found: &dyn Fn(&Value) -> bool| log.iter().position(|e| found(&e["event"]));
    let delivered = |e: &Value| e["name"] == "steer_delivered";
    assert_eq!(log.iter().filter(|e| delivered(&e["event"])).count(), 1);
    assert_eq!(of("UserMessage"), 1, "no turn of its own");
    assert_eq!(of("Interrupt"), 1, "one question in all");
    let written = place(&|e| e["type"] == "ToolCallStart" && e.to_string().contains("second.txt"));
    assert!(place(&delivered) < written, "before its next step");
    let left = http("GET", &format!("{path}/pending"), true, None, None).json();
    assert_eq!(left["pending"], json!([]));
}
