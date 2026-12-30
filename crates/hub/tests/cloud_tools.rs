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
use std::sync::{Mutex, MutexGuard, OnceLock};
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
        Self::start_with(dir, machine, credential, Some(script))
    }

    /// Without a script the agent is on no test model, and there is no sign-in here either.
    fn start_with(dir: &Path, machine: &str, credential: &str, script: Option<&Path>) -> Self {
        let log = dir.join("runner.log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .expect("open its log");
        let port = authority().rsplit(':').next().expect("port").to_owned();
        let mut command = Command::new(var("SM_BIN"));
        command
            .args(["--host", "sandbox"])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", var("TEUMI_DIR")))
            .env("HOME", dir)
            .env("SM_STATE_DIR", dir.join("state"))
            .env("SM_WORKSPACE", "/workspace")
            .env("SM_HUB_URL", format!("http://hub.internal:{port}"))
            .env("SM_MACHINE_ID", machine)
            .env("SM_MACHINE_CREDENTIAL", credential)
            .stdin(Stdio::null())
            .stdout(out.try_clone().expect("its log"))
            .stderr(out);
        if let Some(script) = script {
            command
                .env("SM_TEST_MODEL", "1")
                .env("TEUMI_MOCK_SCRIPT", script);
        }
        let child = command.spawn().expect("start the runner");
        Self { child, log }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The dev user has one workspace for ideas, so the tests that use it take turns, and share it.
static IDEAS: OnceLock<String> = OnceLock::new();
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The ideas workspace's machine, and the turn to use it.
fn ideas_workspace() -> (String, MutexGuard<'static, ()>) {
    let turn = my_turn();
    (IDEAS.get_or_init(make_ideas_workspace).clone(), turn)
}

/// The runners share this machine's /workspace.
fn my_turn() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
fn make_ideas_workspace() -> String {
    own_workspace(
        "Ideas",
        "INSERT INTO idea_clouds (org_id, user_id, workspace_id) VALUES ('org_dev', 'usr_dev', ':id');",
    )
}

#[test]
fn teumi_in_the_cloud_has_the_ideas_tools_at_its_first_question_and_after_a_sleep() {
    let (machine, _turn) = ideas_workspace();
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
    let _turn = my_turn();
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
    let thread = free_task(&machine, &runner, "Do the long work");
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

/// A task in the workspace of `machine` that begins with no questions; its thread.
fn free_task(machine: &str, runner: &Runner, words: &str) -> String {
    wait("/v1/machines", runner, |all| {
        let mut all = all["machines"].as_array().into_iter().flatten();
        all.any(|m| m["machine_id"] == json!(machine) && m["presence"]["state"] == "online")
    });
    let made = send(
        "POST",
        "/v1/threads",
        json!({ "machine_id": machine, "agent": "teumi", "permission_mode": "bypassPermissions",
            "title": words, "workspace": { "path": "/workspace", "spawn": "same_dir" },
            "prompt": { "parts": [{ "type": "text", "text": words }] } }),
        201,
    );
    made["thread_id"].as_str().expect("thread").to_owned()
}

/// The runner's record of what was picked goes with its disk, so the hub has to remember it.
#[test]
fn a_task_that_was_made_to_ask_still_asks_after_its_container_was_lost() {
    let _turn = my_turn();
    let machine = own_workspace("Made to ask", "");
    let credential = dev_credential(&machine);
    let dir = PathBuf::from(var("CLOUD_TEST_DIR")).join("asks-again");
    std::fs::create_dir_all(&dir).expect("its directory");
    let script = dir.join("script.json");
    let write = |name: &str| {
        json!({ "calls": [{ "tool": "write",
            "args": { "path": format!("/workspace/{name}"), "content": "x\n", "overwrite": true } }] })
    };
    let runs = json!({ "runs": [
        { "prompt": "Write one", "turns": [write("one.txt"), { "text": "One." }] },
        { "prompt": "Write two", "turns": [write("two.txt"), { "text": "Two." }] },
    ]});
    std::fs::write(&script, runs.to_string()).expect("write the script");
    let _ = std::fs::remove_file("/workspace/two.txt");

    let runner = Runner::start(&dir, &machine, &credential, &script);
    let thread = free_task(&machine, &runner, "Write one");
    let path = format!("/v1/threads/{thread}");
    let said = |kind: &str| {
        let log = events(&thread);
        log.iter().filter(|e| e["event"]["type"] == kind).count()
    };
    let answer = wait(&path, &runner, |_| said("RunFinished") == 1);
    assert_eq!(said("Interrupt"), 0, "it began with no questions");
    let session = &answer["states"]["session"];
    if !session.to_string().contains("\"effort\"") {
        eprintln!("this teumi is from before it took changes in the middle of a task: skipping");
        return;
    }
    let set = |body: Value| send("POST", &format!("{path}/session"), body, 202);
    set(json!({ "mode_id": "default" }));
    set(json!({ "config": { "id": "effort", "value": "low" } }));
    let picked = |t: &Value| {
        let session = &t["states"]["session"];
        let mut options = session["config_options"].as_array().into_iter().flatten();
        session["current_mode_id"] == "default"
            && options.any(|o| o["id"] == "effort" && o["currentValue"] == "low")
    };
    wait(&path, &runner, picked);

    // The container goes, with the runner's state and Teumi's: a new one starts empty.
    drop(runner);
    std::fs::remove_dir_all(dir.join("state")).expect("drop the state");
    let runner = Runner::start(&dir, &machine, &credential, &script);
    wait(&path, &runner, |_| {
        let log = events(&thread);
        log.iter().any(|e| e["event"]["name"] == "runner_restarted")
    });
    send(
        "POST",
        &format!("{path}/prompts"),
        json!({ "parts": [{ "type": "text", "text": "Write two" }] }),
        202,
    );
    wait(&path, &runner, |_| said("Interrupt") == 1);
    assert!(!Path::new("/workspace/two.txt").exists(), "asked first");
    wait(&path, &runner, picked);
}

/// Dec 29: a cloud workspace's container that stops in the middle of a turn comes back with no
/// record of it (its disk is new, and the runner's state is backed up only when it sleeps). The
/// new runner process says hello with another boot id, so the hub ends the turn it lost, and the
/// next question runs.
#[test]
fn a_turn_lost_with_its_container_ends_and_the_next_question_runs() {
    let (machine, _turn) = ideas_workspace();
    let credential = dev_credential(&machine);
    let idea = send(
        "POST",
        "/v1/ideas",
        json!({ "title": "Mars", "body": "A trip to Mars." }),
        201,
    );
    let id = idea["id"].as_str().expect("id").to_owned();

    let dir = PathBuf::from(var("CLOUD_TEST_DIR")).join("restart");
    std::fs::create_dir_all(&dir).expect("its folder");
    let script = dir.join("script.json");
    let runs = json!({ "runs": [
        { "prompt": "Take your time", "turns": [
            { "calls": [{ "tool": "bash", "args": { "command": "sleep 120" } }] },
            { "text": "Done waiting." },
        ]},
        { "prompt": "Are you there", "turns": [ { "text": "I am here." } ]},
    ]});
    std::fs::write(&script, runs.to_string()).expect("write the script");

    let ask = |question: &str| {
        let body = json!({ "text": question, "machine_id": "cloud" });
        let key = unique("idk", "ask");
        let reply = http(
            "POST",
            &format!("/v1/ideas/{id}/ask"),
            true,
            Some(&key),
            Some(&body),
        );
        assert!(reply.status < 300, "ask: {} {}", reply.status, reply.body);
        reply.json()["thread_id"]
            .as_str()
            .expect("thread")
            .to_owned()
    };
    let export = |thread: &str| {
        http(
            "GET",
            &format!("/v1/threads/{thread}/export"),
            true,
            None,
            None,
        )
        .body
    };
    let until = |thread: &str, runner: &Runner, text: &str| {
        let deadline = Instant::now() + WAIT;
        loop {
            let log = export(thread);
            if log.contains(text) {
                return log;
            }
            assert!(
                Instant::now() < deadline,
                "no {text} in\n{log}\n---- the runner\n{}",
                std::fs::read_to_string(&runner.log).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(250));
        }
    };

    let runner = Runner::start(&dir, &machine, &credential, &script);
    let thread = ask("Take your time");
    until(&thread, &runner, "ToolCallStart");
    // The container goes, with the runner's state: a new one starts empty.
    drop(runner);
    std::fs::remove_dir_all(dir.join("state")).expect("drop the state");
    let runner = Runner::start(&dir, &machine, &credential, &script);
    let log = until(&thread, &runner, "runner_restarted\",\"message\"");
    assert!(
        log.contains("The workspace restarted before this turn finished"),
        "{log}"
    );

    // The next question is not stuck behind the lost one.
    assert_eq!(ask("Are you there"), thread, "one conversation");
    until(&thread, &runner, "I am here.");
}

/// Dec 29: a workspace woke without its sign-in, Teumi ended at once, and the page said "Starting
/// Teumi" for good. The message ends with a reason the page knows (ui/transcript.ts, `SESSION_ENDED`),
/// and runs when it is sent again once the sign-in is back.
#[test]
fn a_wake_without_a_sign_in_ends_the_message_with_a_reason_and_it_can_be_sent_again() {
    let _turn = my_turn();
    let machine = own_workspace("Signed out", "");
    let credential = dev_credential(&machine);
    let dir = PathBuf::from(var("CLOUD_TEST_DIR")).join("signed-out");
    std::fs::create_dir_all(&dir).expect("its directory");
    let script = dir.join("script.json");
    let runs = json!({ "runs": [
        { "prompt": "Say one", "turns": [{ "text": "One." }] },
        { "prompt": "Say two", "turns": [{ "text": "Two." }] },
    ]});
    std::fs::write(&script, runs.to_string()).expect("write the script");

    let runner = Runner::start(&dir, &machine, &credential, &script);
    let thread = free_task(&machine, &runner, "Say one");
    let path = format!("/v1/threads/{thread}");
    let ended = |kind: &str| -> Vec<Value> {
        let log = events(&thread);
        log.into_iter()
            .map(|e| e["event"].clone())
            .filter(|e| e["type"] == kind)
            .collect()
    };
    let say_two = || {
        let body = json!({ "parts": [{ "type": "text", "text": "Say two" }] });
        send("POST", &format!("{path}/prompts"), body, 202);
    };
    wait(&path, &runner, |_| ended("RunFinished").len() == 1);
    drop(runner);

    for (lost, reason) in [
        (false, "the agent stopped. "),
        (true, "the agent isn't signed in in this workspace. "),
    ] {
        // What the Workspace DO leaves for the runner when a wake can't bring the sign-in back.
        if lost {
            std::fs::write(dir.join("state/login-missing"), "").expect("say it is lost");
        }
        let before = ended("RunError").len();
        let runner = Runner::start_with(&dir, &machine, &credential, None);
        say_two();
        wait(&path, &runner, |_| ended("RunError").len() > before);
        let error = ended("RunError").pop().expect("its end");
        eprintln!("ENDED {error}");
        let message = error["message"].as_str().expect("why");
        assert!(
            message.contains("the agent's session ended before it "),
            "{message}"
        );
        assert!(message.contains(reason), "{message}");
    }

    std::fs::remove_file(dir.join("state/login-missing")).expect("signed in again");
    let runner = Runner::start(&dir, &machine, &credential, &script);
    say_two();
    wait(&path, &runner, |_| ended("RunFinished").len() == 2);
}
