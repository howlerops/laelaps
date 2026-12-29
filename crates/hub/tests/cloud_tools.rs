//! Live suite for an agent's tools in the cloud (Dec 29: the first real "Show me a sketch" there
//! found none): the runner as a cloud workspace runs it (`sm --host sandbox`, its hub at
//! `http://hub.internal`), the Teumi that workspaces have, and a real hub. Only the model is played
//! (docs/MOCK_SCRIPT.md in Teumi): it looks for its tools and calls them, and what they answer is what
//! the hub says. Needs the parts of a workspace that a test machine lacks, so run it with
//! `TEUMI_BIN=<a teumi binary> bash scripts/cloud-tools-test.sh`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::cloud::{send, sql};
use common::{authority, dev_credential, http, unique};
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

/// The dev user's workspace for ideas, as a first question makes it. Nothing runs workspaces here.
fn ideas_workspace() -> String {
    // The first machine of the dev org makes the org's row too.
    send(
        "POST",
        "/v1/machines",
        json!({ "name": unique("mch", "x") }),
        201,
    );
    let workspace = unique("ws", "ideas");
    let machine = sandbox_machine_id("org_dev", &workspace);
    sql(&format!(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, run_state) VALUES \
         ('{workspace}', 'org_dev', 'Ideas', 'cloud', 'usr_dev', 'running'); \
         INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES ('{machine}', \
         'org_dev', 'sandbox', 'sandbox', '{hash}'); \
         INSERT INTO idea_clouds (org_id, user_id, workspace_id) VALUES ('org_dev', 'usr_dev', \
         '{workspace}');",
        hash = "0".repeat(64)
    ));
    machine
}

#[test]
fn teumi_in_the_cloud_has_the_ideas_tools_at_its_first_question_and_after_a_sleep() {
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
