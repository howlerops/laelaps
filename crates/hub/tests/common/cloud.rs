//! A cloud workspace in the hub's local D1, and what happens in a task on it, for the suites of
//! shared context (tests/context_route.rs, tests/context_teumi.rs)
//! and of an agent's tools in the cloud (tests/cloud_tools.rs).

use std::process::Command;

use hub::workspace_do::credential::sandbox_machine_id;
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

use super::{http, now_ms, unique};

const ORG: &str = "org_dev";

/// Runs `sql` on the hub's local D1.
pub fn sql(sql: &str) {
    let var = |name: &str| {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("{name} is unset: run it with scripts/hub-test.sh"))
    };
    // The running hub holds the same SQLite file: a write of its own can make this one find it
    // locked (SQLITE_BUSY, Dec 29). Wait and try again, a few times.
    for tries in 1..=8u64 {
        let out = Command::new("wrangler")
            .args(["d1", "execute", "DB", "--local", "--persist-to"])
            .arg(var("HUB_PERSIST"))
            .args(["--command", sql])
            .current_dir(var("HUB_DIR"))
            .output()
            .expect("run wrangler");
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            return;
        }
        if !all.contains("SQLITE_BUSY") || tries == 8 {
            panic!("{all}");
        }
        std::thread::sleep(std::time::Duration::from_millis(250 * tries));
    }
}

pub fn send(method: &str, path: &str, body: Value, status: u16) -> Value {
    let key = unique("idk", "ctx");
    let reply = http(method, path, true, Some(&key), Some(&body));
    assert_eq!(reply.status, status, "{method} {path}: {}", reply.body);
    reply.json()
}

/// The machine of a new cloud workspace that holds `repo`.
pub fn cloud_machine(repo: &str) -> String {
    // The first machine of the dev org makes the org's row too.
    let named = json!({ "name": unique("mch", "ctx") });
    send("POST", "/v1/machines", named, 201);
    let workspace = unique("ws", "ctx");
    let machine = sandbox_machine_id(ORG, &workspace);
    sql(&format!(
        "INSERT INTO workspaces (id, org_id, name, kind, repos) VALUES ('{workspace}', '{ORG}', \
         '{workspace}', 'cloud', '[{{\"repo\":\"{repo}\",\"dir\":\"site\",\"work_branch\":\"sm/ctx\"}}]'); \
         INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES ('{machine}', \
         '{ORG}', 'sandbox', 'sandbox', '{hash}');",
        hash = "0".repeat(64)
    ));
    machine
}

/// A token for the agent of a running task, as its runner is handed one.
pub fn task_token(thread: &str, task: &str) -> String {
    let made = send(
        "POST",
        "/v1/dev/fleet/tokens",
        json!({ "thread_id": thread, "task_id": task, "run_id": "run_1" }),
        201,
    );
    made["token"].as_str().expect("token").to_owned()
}

/// Something that happens in the task, as its runner reports it.
pub fn event(thread: &str, task: &str, event: Value) {
    let envelope = json!({
        "v": 1, "seq": 0, "thread_id": thread, "task_id": task, "run_id": "run_1",
        "ts": format_timestamp(now_ms()), "event": event,
    });
    let path = format!("/v1/dev/threads/{thread}/events");
    let reply = http("POST", &path, true, None, Some(&envelope));
    assert_eq!(reply.status, 200, "dev append: {}", reply.body);
}
