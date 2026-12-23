//! The workspace terminal (M4-008b, docs/ops/harness-login.md): where a person signs in to Claude
//! Code with their own Claude account inside their cloud workspace, and runs it there, as on a
//! Sprite. Served by the A2A Worker (`workspace_do::routes`):
//!
//! | Route | Auth |
//! | --- | --- |
//! | `POST /v1/workspaces/{id}/terminal-ticket` | session token, the workspace's owner: `{ticket, expires_at}`, one use within 60 s |
//! | `GET /v1/workspaces/{id}/terminal?program=&cols=&rows=` (WebSocket) | session token or `ticket=`, the workspace's owner; audited `workspace.terminal` |
//!
//! Only the person who made the workspace may open it: a sign-in is that person's own Claude
//! account, which nobody else may use. The program is one of the Workspace DO's fixed Claude Code
//! programs (`login`, `setup-token`, `status`, `claude`, `continue`, `logout`, `forget-token`;
//! `workers/workspace/src/terminal.ts`) or, since M4-009a, one of the other agents' sign-in
//! programs ([`AGENT_PROGRAMS`]: Codex, omp and Teumi with a ChatGPT account). `setup-token` (M4-008c) makes the long-lived token tasks
//! and copies use; it runs inside the sandbox so that the token never crosses this route,
//! never a shell line. The A2A Worker hands the DO a fresh upgrade with only the program and size;
//! from then on the bytes go between the client and the DO, and nothing here reads, logs or keeps
//! them. The sign-in's token never crosses this route: Claude Code exchanges the code the person
//! pastes for it, with Anthropic, from inside the sandbox, and keeps it in its own config directory.

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, Role};
use crate::threads::ApiError;

/// The programs the Workspace DO's terminal runs, as `workers/workspace/src/terminal.ts` names them.
pub const PROGRAMS: [&str; 7] = [
    "login",
    "setup-token",
    "status",
    "claude",
    "continue",
    "logout",
    "forget-token",
];
/// The other agents' sign-in programs (M4-009a, docs/ops/agents-in-workspaces.md), as the
/// Workspace DO names them (`AGENT_PROGRAMS` in terminal.ts): Codex's device-code sign-in and its
/// status, omp's and Teumi's ChatGPT sign-ins, and Teumi's status. None of them signs in to a
/// Claude plan: that runs only through the unmodified Claude Code, above.
pub const AGENT_PROGRAMS: [&str; 5] = [
    "codex-login",
    "codex-status",
    "omp-login",
    "teumi-login",
    "teumi-status",
];
/// The program when none is given: Claude Code's own sign-in.
pub const DEFAULT_PROGRAM: &str = "login";

/// The terminal a request asks for: the Workspace DO path and query to open, with nothing of the
/// client's query but the program and the size (a `ticket` never goes on).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub program: String,
    /// `/terminal?program=...&cols=...&rows=...`
    pub path: String,
}

/// Reads `program`, `cols` and `rows` from a query string. `400` for an unknown program or a size
/// that is not 10 to 500 columns or 10 to 200 rows (the DO checks them again).
pub fn parse(query: Option<&str>) -> Result<Terminal, ApiError> {
    let mut program = DEFAULT_PROGRAM.to_owned();
    let mut size: Vec<(&str, u32)> = Vec::new();
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "program" => {
                program = PROGRAMS
                    .iter()
                    .chain(AGENT_PROGRAMS.iter())
                    .find(|p| **p == value)
                    .ok_or_else(|| {
                        ApiError::invalid_request(format!(
                            "program must be one of {}, {}",
                            PROGRAMS.join(", "),
                            AGENT_PROGRAMS.join(", ")
                        ))
                    })?
                    .to_string();
            }
            "cols" | "rows" => {
                let max = if key == "cols" { 500 } else { 200 };
                let n = value
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (10..=max).contains(n) && !value.starts_with('0'))
                    .ok_or_else(|| {
                        ApiError::invalid_request(format!("{key} must be 10 to {max}"))
                    })?;
                size.retain(|(k, _)| *k != key);
                size.push((if key == "cols" { "cols" } else { "rows" }, n));
            }
            _ => {}
        }
    }
    let mut path = format!("/terminal?program={program}");
    for (key, n) in size {
        path.push_str(&format!("&{key}={n}"));
    }
    Ok(Terminal { program, path })
}

/// Checks that `caller` may open the terminal of `workspace_id`: a member of its org (viewer or
/// above) who is the workspace's owner, on a cloud workspace that is not archived. `404` for
/// another org's or a missing one, `403` for anyone else in the org.
pub async fn authorize(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
) -> Result<(), ApiError> {
    owned(
        db,
        caller,
        workspace_id,
        "only the workspace's owner may open its terminal: a sign-in there is that person's own account",
    )
    .await
}

/// Checks that `caller` owns the cloud workspace `workspace_id` (as [`authorize`]), with
/// `refusal` as the `403`'s message. Also for its sign-ins (`login::signins`, M7-012c).
pub async fn owned(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    refusal: &str,
) -> Result<(), ApiError> {
    caller.require(Role::Viewer)?;
    let rows = db
        .query(
            "SELECT owner_user_id, status FROM workspaces \
             WHERE id = ? AND org_id = ? AND kind = 'cloud'",
            &[workspace_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(|error| ApiError::internal(format!("workspaces: {error}")))?;
    let row = rows
        .first()
        .filter(|row| row.get("status").and_then(Value::as_str) != Some("archived"))
        .ok_or_else(|| ApiError::new(404, "not_found", "no such workspace"))?;
    if row.get("owner_user_id").and_then(Value::as_str) != Some(caller.user_id.as_str()) {
        return Err(ApiError::new(403, "forbidden", refusal.to_owned()));
    }
    Ok(())
}

/// The audit row of an opened terminal: who, which workspace, which program. Never a byte of it.
pub async fn record(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    terminal: &Terminal,
    request_id: &str,
) -> Result<(), ApiError> {
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.terminal",
            "workspace",
            workspace_id,
            request_id,
            json!({ "program": terminal.program }),
        ),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_and_sizes_are_checked_and_nothing_else_goes_on() {
        assert_eq!(
            parse(None).unwrap(),
            Terminal {
                program: "login".into(),
                path: "/terminal?program=login".into()
            }
        );
        let t = parse(Some(
            "program=continue&cols=120&rows=40&ticket=sst_x&evil=1",
        ))
        .unwrap();
        assert_eq!(t.path, "/terminal?program=continue&cols=120&rows=40");
        assert_eq!(
            parse(Some("cols=90&cols=100")).unwrap().path,
            "/terminal?program=login&cols=100"
        );
        for program in AGENT_PROGRAMS {
            let t = parse(Some(&format!("program={program}&cols=500"))).unwrap();
            assert_eq!(t.path, format!("/terminal?program={program}&cols=500"));
        }
        for bad in [
            "program=bash",
            "program=codex",
            "program=omp-login%20anthropic",
            "program=teumi-login-anthropic",
            "program=claude%20--dangerously-skip-permissions",
            "program=",
            "cols=9",
            "cols=501",
            "rows=201",
            "rows=-1",
            "cols=0100",
            "cols=1e2",
        ] {
            assert_eq!(parse(Some(bad)).unwrap_err().status, 400, "{bad}");
        }
    }
}
