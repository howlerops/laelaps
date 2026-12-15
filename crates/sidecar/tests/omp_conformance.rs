//! Conformance of a real oh-my-pi (`omp acp`) agent against the runner's ACP client (M7-002).
//!
//! These tests need the `omp` binary (npm `@oh-my-pi/pi-coding-agent`, which needs Bun). They
//! look for it in `OMP_BIN`, then on `PATH`, and pass with a note when it is missing, so CI
//! without omp stays green. They send no prompt, so no model or provider login is needed:
//! `HOME` points at an empty temp dir, which keeps the user's `~/.omp` out of the test.

use std::path::{Path, PathBuf};
use std::time::Duration;

use protocol::acp::{
    CreateElicitationRequest, CreateElicitationResponse, CreateTerminalRequest,
    CreateTerminalResponse, KillTerminalRequest, KillTerminalResponse, ReadTextFileRequest,
    ReadTextFileResponse, ReleaseTerminalRequest, ReleaseTerminalResponse,
    RequestPermissionRequest, RequestPermissionResponse, SessionConfigId, SessionConfigOptionValue,
    TerminalOutputRequest, TerminalOutputResponse, WaitForTerminalExitRequest,
    WaitForTerminalExitResponse, WriteTextFileRequest, WriteTextFileResponse,
};
use serde_json::Value;
use sidecar::acp::client::{AcpClient, ClientHandler};
use tempfile::TempDir;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(60);

/// The agent is never prompted, so it should never call back; any call is a test failure.
struct Refuse;

impl ClientHandler for Refuse {
    async fn request_permission(
        &self,
        _: RequestPermissionRequest,
    ) -> anyhow::Result<RequestPermissionResponse> {
        anyhow::bail!("unexpected session/request_permission")
    }
    async fn create_elicitation(
        &self,
        _: CreateElicitationRequest,
    ) -> anyhow::Result<CreateElicitationResponse> {
        anyhow::bail!("unexpected elicitation/create")
    }
    async fn read_text_file(&self, _: ReadTextFileRequest) -> anyhow::Result<ReadTextFileResponse> {
        anyhow::bail!("unexpected fs/read_text_file")
    }
    async fn write_text_file(
        &self,
        _: WriteTextFileRequest,
    ) -> anyhow::Result<WriteTextFileResponse> {
        anyhow::bail!("unexpected fs/write_text_file")
    }
    async fn create_terminal(
        &self,
        _: CreateTerminalRequest,
    ) -> anyhow::Result<CreateTerminalResponse> {
        anyhow::bail!("unexpected terminal/create")
    }
    async fn terminal_output(
        &self,
        _: TerminalOutputRequest,
    ) -> anyhow::Result<TerminalOutputResponse> {
        anyhow::bail!("unexpected terminal/output")
    }
    async fn wait_for_terminal_exit(
        &self,
        _: WaitForTerminalExitRequest,
    ) -> anyhow::Result<WaitForTerminalExitResponse> {
        anyhow::bail!("unexpected terminal/wait_for_exit")
    }
    async fn kill_terminal(&self, _: KillTerminalRequest) -> anyhow::Result<KillTerminalResponse> {
        anyhow::bail!("unexpected terminal/kill")
    }
    async fn release_terminal(
        &self,
        _: ReleaseTerminalRequest,
    ) -> anyhow::Result<ReleaseTerminalResponse> {
        anyhow::bail!("unexpected terminal/release")
    }
}

/// `OMP_BIN`, else the first executable `omp` on `PATH`.
fn omp_bin() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("OMP_BIN") {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("omp"))
        .find(|candidate| candidate.is_file())
}

fn spawn(bin: &Path, home: &Path) -> AcpClient<Refuse> {
    let mut command = Command::new(bin);
    command
        .arg("acp")
        .env("HOME", home)
        .stderr(std::process::Stdio::null());
    let (updates, _rx) = mpsc::unbounded_channel();
    AcpClient::spawn(command, Refuse, updates).expect("spawn omp acp")
}

macro_rules! omp_or_skip {
    () => {
        match omp_bin() {
            Some(bin) => bin,
            None => {
                eprintln!("omp not found (set OMP_BIN or put omp on PATH): skipping");
                return;
            }
        }
    };
}

#[tokio::test]
async fn omp_initializes_with_acp_v1_and_session_capabilities() {
    let bin = omp_or_skip!();
    let home = TempDir::new().unwrap();
    let client = spawn(&bin, home.path());

    let init = timeout(IO_TIMEOUT, client.initialize())
        .await
        .expect("initialize in time")
        .expect("initialize");
    let init = serde_json::to_value(&init).unwrap();

    assert_eq!(init["protocolVersion"], 1, "{init}");
    assert_eq!(init["agentInfo"]["name"], "omp", "{init}");
    let caps = &init["agentCapabilities"];
    assert_eq!(caps["loadSession"], true, "{caps}");
    // `fork` shows up only with some local state under ~/.omp, so it is not required here.
    for cap in ["list", "resume", "close"] {
        assert!(
            caps["sessionCapabilities"].get(cap).is_some(),
            "session capability {cap} missing: {caps}"
        );
    }
    // The runner forwards http and sse MCP servers only when the agent says it takes them.
    assert_eq!(caps["mcpCapabilities"]["http"], true, "{caps}");
    assert_eq!(caps["mcpCapabilities"]["sse"], true, "{caps}");
}

#[tokio::test]
async fn omp_session_new_advertises_mode_and_model_config_options() {
    let bin = omp_or_skip!();
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let client = spawn(&bin, home.path());
    timeout(IO_TIMEOUT, client.initialize())
        .await
        .expect("initialize in time")
        .expect("initialize");

    let session = timeout(
        IO_TIMEOUT,
        client.new_session_response(work.path(), Vec::new()),
    )
    .await
    .expect("session/new in time")
    .expect("session/new");

    let advertised = client
        .advertised(&session.session_id)
        .expect("the client remembers what session/new advertised");
    let options: Value =
        serde_json::to_value(advertised.config_options.expect("config options")).unwrap();
    let ids: Vec<&str> = options
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|option| option["id"].as_str())
        .collect();
    assert!(ids.contains(&"mode"), "{ids:?}");
    assert!(ids.contains(&"model"), "{ids:?}");

    let mode = options
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["id"] == "mode")
        .unwrap();
    let values: Vec<&str> = mode["options"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|option| option["value"].as_str())
        .collect();
    assert!(values.contains(&"plan"), "omp's plan mode: {values:?}");

    // The runner switches mode through session/set_config_option (client-api §5.5a).
    timeout(
        IO_TIMEOUT,
        client.set_config_option(
            &session.session_id,
            SessionConfigId::new("mode"),
            SessionConfigOptionValue::value_id("plan"),
        ),
    )
    .await
    .expect("set_config_option in time")
    .expect("set mode to plan");
}
