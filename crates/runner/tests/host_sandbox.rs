//! `sm --host sandbox` (M1A-016): the runner inside a Cloudflare sandbox. The hub hands it the
//! sign-in details as environment variables; the runner keeps them in memory only, removes them
//! from its own environment and says `host_mode: sandbox` in its hello.
#![cfg(unix)]

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};

const WAIT: Duration = Duration::from_secs(20);
const CREDENTIAL: &str = "smm_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn sm() -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_sm"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test]
async fn missing_variables_are_named_and_the_credential_is_never_printed() {
    let dir = TempDir::new().unwrap();
    let output = sm()
        .args(["--host", "sandbox"])
        .env("HOME", dir.path())
        .env("SM_STATE_DIR", dir.path().join("state"))
        .env("SM_MACHINE_CREDENTIAL", CREDENTIAL)
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stderr.contains("SM_HUB_URL"), "{stderr}");
    assert!(stderr.contains("SM_MACHINE_ID"), "{stderr}");
    assert!(!stderr.contains(CREDENTIAL) && !stdout.contains(CREDENTIAL));
}

#[tokio::test]
async fn other_host_modes_are_refused() {
    for args in [
        &["--host", "cloud"][..],
        &["--host"][..],
        &["--host", "local"][..],
    ] {
        let output = sm().args(args).output().await.unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("sm --host sandbox"), "{args:?}: {stderr}");
    }
}

/// Keeps the request's credential headers and echoes the subprotocol.
struct Record(Arc<Mutex<Vec<String>>>);

impl Callback for Record {
    fn on_request(self, req: &Request, mut resp: Response) -> Result<Response, ErrorResponse> {
        let mut seen = self.0.lock().unwrap();
        for name in [AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL] {
            if let Some(value) = req.headers().get(&name) {
                seen.push(value.to_str().unwrap_or_default().to_owned());
            }
        }
        seen.push(req.uri().path().to_owned());
        if let Some(protocol) = req.headers().get(SEC_WEBSOCKET_PROTOCOL) {
            resp.headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, protocol.clone());
        }
        Ok(resp)
    }
}

fn holds_credential(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(holds_credential(&path));
        } else if std::fs::read(&path)
            .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(CREDENTIAL))
        {
            found.push(path.display().to_string());
        }
    }
    found
}

#[tokio::test]
async fn the_sandbox_runner_signs_in_from_memory_and_says_sandbox() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub = format!("http://{}", listener.local_addr().unwrap());
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let state = home.path().join("state");
    let mut child = sm()
        .args(["--host", "sandbox"])
        .env("HOME", home.path())
        .env("SM_STATE_DIR", &state)
        .env("SM_WORKSPACE", workspace.path())
        .env("SM_HUB_URL", &hub)
        .env("SM_MACHINE_ID", "mch_sandbox")
        .env("SM_MACHINE_CREDENTIAL", CREDENTIAL)
        .spawn()
        .unwrap();

    let (stream, _) = tokio::time::timeout(WAIT, listener.accept())
        .await
        .expect("the sandbox runner did not connect")
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, Record(Arc::clone(&seen)))
        .await
        .unwrap();
    let hello: Value = loop {
        match tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("no hello")
        {
            Some(Ok(Message::Text(text))) => break serde_json::from_str(text.as_str()).unwrap(),
            Some(Ok(_)) => {}
            other => panic!("connection ended: {other:?}"),
        }
    };
    assert_eq!(hello["t"], "hello");
    assert_eq!(hello["machine_id"], "mch_sandbox");
    assert_eq!(hello["capabilities"]["host_mode"], "sandbox");
    assert_eq!(hello["capabilities"]["spawn"][0], "same_dir");
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|value| value.contains(CREDENTIAL)),
        "the credential was not offered: {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|value| value == "/v1/machines/mch_sandbox/tunnel"),
        "{seen:?}"
    );

    // The credential is in no file the runner wrote (host_sandbox_env.rs checks that it leaves
    // the environment).
    assert_eq!(holds_credential(home.path()), Vec::<String>::new());
    // The workspace was trusted at start.
    let store = runner::trust::TrustStore::new(&state, home.path());
    assert!(
        store.is_trusted(workspace.path()).unwrap(),
        "the workspace is not trusted"
    );

    child.start_kill().unwrap();
    let output = child.wait_with_output().await.unwrap();
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!printed.contains(CREDENTIAL), "the credential was printed");
}
