//! A `run` step (M5C-006): one command in the flow's workspace. The engine renders it when the
//! attempt starts ([`rendered`]: each `{{ }}` value shell-quoted, so an input stays one word);
//! the host reads that back as an [`ExecRequest`] ([`request`]), runs it through a
//! [`WorkspaceExec`] (the runner's exec over the tunnel in production, for local and sandbox
//! workspaces alike; a local process in tests), and completes the step with [`outcome`]:
//! `exit_code`, `stdout` and `stderr`, each stream cut to its last [`MAX_STREAM_BYTES`] and
//! redacted. A command that exits non-zero still succeeds as a step, so `when` and loops can
//! read its exit code; only a command that could not run (or ran out of time) fails the attempt.

use std::collections::BTreeMap;
use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::engine::{StartStep, StepFailure, StepOutcome};
use crate::schema::RunSpec;

/// The most of each stream the step keeps: the end, where errors usually are.
pub const MAX_STREAM_BYTES: usize = 16 * 1024;

/// What the host runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The step's `timeout`, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// The attempt's key: a host that sees it twice runs the command once.
    pub idempotency_key: String,
}

/// What came back from a command that ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecResult {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// Why a command did not run to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    /// It ran past the step's timeout and was stopped.
    TimedOut,
    /// The workspace could not run it (no machine, tunnel down, spawn failed).
    Unavailable(String),
}

/// Runs one command in the flow's workspace.
pub trait WorkspaceExec {
    fn exec(
        &mut self,
        request: &ExecRequest,
    ) -> impl Future<Output = Result<ExecResult, ExecError>>;
}

/// The attempt's `with` for a run step: `command` rendered with `shell` (values quoted),
/// `cwd` and each `env` value with `plain` (they are not parsed by a shell).
pub fn rendered(
    spec: &RunSpec,
    shell: impl Fn(&str) -> Result<String, String>,
    plain: impl Fn(&str) -> Result<String, String>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let command = shell(spec.command()).map_err(|error| format!("run: {error}"))?;
    out.insert("command".into(), command.into());
    if let RunSpec::Full { cwd, env, .. } = spec {
        if let Some(cwd) = cwd {
            let cwd = plain(cwd).map_err(|error| format!("run.cwd: {error}"))?;
            out.insert("cwd".into(), cwd.into());
        }
        if !env.is_empty() {
            let mut vars = Map::new();
            for (name, value) in env {
                let value = plain(value).map_err(|error| format!("run.env.{name}: {error}"))?;
                vars.insert(name.clone(), value.into());
            }
            out.insert("env".into(), Value::Object(vars));
        }
    }
    Ok(out)
}

/// The command a started run step asks for.
pub fn request(start: &StartStep) -> Result<ExecRequest, String> {
    let with = start
        .with
        .as_ref()
        .ok_or_else(|| format!("step {} is not a run step", start.step_ref.step_id))?;
    let command = with
        .get("command")
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| format!("step {} has no command", start.step_ref.step_id))?;
    let env = with
        .get("env")
        .and_then(Value::as_object)
        .map(|vars| {
            vars.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    Ok(ExecRequest {
        command: command.to_owned(),
        cwd: with.get("cwd").and_then(Value::as_str).map(str::to_owned),
        env,
        timeout_ms: start.step.timeout.as_ref().map(|t| t.as_secs() * 1_000),
        idempotency_key: start.idempotency_key.clone(),
    })
}

/// Runs a started run step and returns its outcome.
pub async fn run(
    exec: &mut impl WorkspaceExec,
    start: &StartStep,
    redact: impl Fn(&str) -> String,
) -> StepOutcome {
    match request(start) {
        Ok(request) => {
            let result = exec.exec(&request).await;
            outcome(result, &request, redact)
        }
        Err(error) => StepOutcome::Failed(StepFailure::new(error, false)),
    }
}

/// The step's outcome: the exit code and both streams, cut and redacted (the host's `redact`,
/// then any value of a secret-looking `env` variable); or a failure another attempt may fix.
pub fn outcome(
    result: Result<ExecResult, ExecError>,
    request: &ExecRequest,
    redact: impl Fn(&str) -> String,
) -> StepOutcome {
    match result {
        Ok(result) => {
            let clean = |text: &str| clip(&hide_env(&redact(text), &request.env));
            let fields = json!({
                "exit_code": result.exit_code,
                "stdout": clean(&result.stdout),
                "stderr": clean(&result.stderr),
            });
            match fields {
                Value::Object(fields) => StepOutcome::Succeeded(fields),
                _ => unreachable!("json! of an object"),
            }
        }
        Err(ExecError::TimedOut) => StepOutcome::Failed(StepFailure::new(
            "the command ran past the step's timeout and was stopped",
            true,
        )),
        Err(ExecError::Unavailable(why)) => StepOutcome::Failed(StepFailure::new(
            format!("the workspace could not run the command: {why}"),
            true,
        )),
    }
}

/// An env variable whose name says it holds a secret.
fn secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "KEY",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
    ]
    .iter()
    .any(|word| upper.contains(word))
}

fn hide_env(text: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = text.to_owned();
    for (name, value) in env {
        if secret_name(name) && value.len() >= 4 {
            out = out.replace(value.as_str(), &format!("[redacted:{name}]"));
        }
    }
    out
}

/// The end of `text`, at most [`MAX_STREAM_BYTES`], with a note of what was cut.
pub fn clip(text: &str) -> String {
    if text.len() <= MAX_STREAM_BYTES {
        return text.to_owned();
    }
    let mut start = text.len() - MAX_STREAM_BYTES;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[... {start} bytes cut]\n{}", &text[start..])
}
