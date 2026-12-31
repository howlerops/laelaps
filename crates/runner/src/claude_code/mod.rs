//! The `claude-code` harness (M4-008c, docs/ops/harness-login.md): tasks Laelaps launches run the
//! unmodified Claude Code binary, headless, on the workspace owner's own Claude sign-in.
//!
//! Claude Code has no ACP mode, and the runner's sessions speak ACP. So `sm claude-acp` is a small
//! ACP agent ([`adapter`]) that runs `claude -p --input-format stream-json --output-format
//! stream-json --verbose` and restates its lines as ACP updates ([`stream`]). Approvals go through
//! Claude Code's documented `--permission-prompt-tool`: a one-tool MCP server, `sm claude-approve`
//! ([`approve`]), hands each prompt to the adapter, which asks the hub as an ACP
//! `session/request_permission`. Nothing here uses the Agent SDK.
//!
//! The sign-in, in order of preference ([`auth`]):
//! 1. the long-lived token the owner made with `claude setup-token` in the workspace terminal
//!    ([`token`], kept in [`TOKEN_FILE`] under Claude Code's config dir, mode 0600), read when
//!    `claude` starts and given to it as `CLAUDE_CODE_OAUTH_TOKEN`. New workspaces copy this file
//!    from the owner's signed-in workspace (the Workspace Worker moves it; the hub never sees it);
//! 2. the owner's own interactive sign-in in that config dir (`.credentials.json`), as Claude Code
//!    finds it itself;
//! 3. neither: a model key at the edge (M4-004). `ANTHROPIC_API_KEY` is then the placeholder
//!    [`KEY_PLACEHOLDER`], which the outbound handler replaces with the workspace's bound key.
//!
//! Nothing here logs, prints or stores the token. It is read from its file into the child's
//! environment and nowhere else.

pub mod adapter;
pub mod approve;
pub mod plan;
pub mod stream;
pub mod token;

use std::path::{Path, PathBuf};

/// Claude Code's config directory for the `harness` user: where the owner's sign-in lands
/// (M4-008b) and the setup token's file lives.
pub const CONFIG_DIR: &str = "/home/harness/.claude";

/// The setup token's file, relative to the config dir. The Workspace Worker copies this file and
/// nothing else of the config dir into a new workspace (`HARNESS_TOKEN_FILE` in
/// workers/workspace/src/types.ts names the same path).
pub const TOKEN_FILE: &str = "laelaps/oauth-token";

/// The model-key placeholder (as `crates/loadout`'s): the outbound handler drops the request's own
/// `x-api-key` on a host with a binding and sets the bound key.
pub const KEY_PLACEHOLDER: &str = "sm-placeholder-injected-by-outbound-handler";

/// The MCP server name and tool of the permission prompt tool.
pub const APPROVE_SERVER: &str = "laelaps";
pub const APPROVE_TOOL: &str = "mcp__laelaps__approve";

/// Variables that would put another credential ahead of the owner's sign-in (code.claude.com/
/// docs/en/authentication, "Authentication precedence"), removed from every `claude` the harness
/// starts before its own auth is set.
pub const CREDENTIAL_ENV: [&str; 4] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_PROFILE",
];

/// Claude Code settings every harness run gets: no self-update (the image pins the binary), no
/// optional traffic.
pub const QUIET_ENV: [(&str, &str); 3] = [
    ("DISABLE_AUTOUPDATER", "1"),
    ("DISABLE_UPDATES", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
];

/// How a `claude` the harness starts signs in.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    /// The owner's setup token, from [`TOKEN_FILE`].
    Token(String),
    /// The owner's interactive sign-in in the config dir; Claude Code reads it itself.
    SignIn,
    /// No sign-in: the workspace's model key, injected at the edge.
    KeyAtEdge,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.write_str(match self {
            Auth::Token(_) => "Token(..)",
            Auth::SignIn => "SignIn",
            Auth::KeyAtEdge => "KeyAtEdge",
        })
    }
}

/// The config dir from `CLAUDE_CONFIG_DIR` (the runner sets it for this harness), else
/// [`CONFIG_DIR`].
pub fn config_dir_from(env: Option<std::ffi::OsString>) -> PathBuf {
    env.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(CONFIG_DIR))
}

/// The sign-in a `claude` in `config_dir` gets: the setup token if its file holds one, else the
/// interactive sign-in if `.credentials.json` is there, else the key at the edge.
pub fn auth(config_dir: &Path) -> Auth {
    if let Some(token) = token::read(&config_dir.join(TOKEN_FILE)) {
        return Auth::Token(token);
    }
    if std::fs::metadata(config_dir.join(".credentials.json")).is_ok_and(|m| m.len() > 0) {
        return Auth::SignIn;
    }
    Auth::KeyAtEdge
}

/// Puts `auth` and the quiet settings on `cmd`: every credential variable removed first, then
/// `CLAUDE_CONFIG_DIR`, then the one the sign-in needs.
pub fn apply_env(cmd: &mut tokio::process::Command, config_dir: &Path, auth: &Auth) {
    for name in CREDENTIAL_ENV {
        cmd.env_remove(name);
    }
    cmd.env("CLAUDE_CONFIG_DIR", config_dir);
    for (name, value) in QUIET_ENV {
        cmd.env(name, value);
    }
    match auth {
        Auth::Token(token) => {
            cmd.env("CLAUDE_CODE_OAUTH_TOKEN", token);
        }
        Auth::SignIn => {}
        Auth::KeyAtEdge => {
            cmd.env("ANTHROPIC_API_KEY", KEY_PLACEHOLDER);
        }
    }
}

/// The permission modes the harness offers (Claude Code's `--permission-mode` values that make
/// sense for a task), the first being the default.
pub const MODES: [(&str, &str); 5] = [
    ("default", "Ask for approval"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan only"),
    ("dontAsk", "Deny what would ask"),
    ("bypassPermissions", "Skip approvals"),
];

/// The arguments of the headless `claude` for one session (headless docs and the CLI reference):
/// stream-json both ways, `--verbose` (stream-json output needs it), the permission mode,
/// approvals through [`APPROVE_TOOL`] for all but the hub's read-only search, only the MCP servers in `mcp_config` (so a repo's own
/// `.mcp.json` does not start servers the runner did not pass), and `--session-id` for a new
/// session or `--resume` for one Claude Code already has.
pub fn claude_args(mode: &str, session: &str, resume: bool, mcp_config: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        mode,
        "--permission-prompt-tool",
        APPROVE_TOOL,
        "--allowedTools",
        crate::harness::CONTEXT_SEARCH_TOOL,
        "--strict-mcp-config",
        "--mcp-config",
        mcp_config,
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(if resume { "--resume" } else { "--session-id" }.to_owned());
    args.push(session.to_owned());
    args
}

/// A random UUID v4 (Claude Code's `--session-id` must be one).
pub fn new_session_id() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Whether `id` looks like a UUID (so a session id from the hub can go to `--resume`).
pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(cmd: &tokio::process::Command) -> Vec<(String, Option<String>)> {
        cmd.as_std()
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn the_token_file_wins_then_the_sign_in_then_the_edge_key() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(auth(dir.path()), Auth::KeyAtEdge);
        std::fs::write(dir.path().join(".credentials.json"), "{}").unwrap();
        assert_eq!(auth(dir.path()), Auth::SignIn);
        token::save(
            &dir.path().join(TOKEN_FILE),
            "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123",
        )
        .unwrap();
        assert_eq!(
            auth(dir.path()),
            Auth::Token("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123".into())
        );
        assert_eq!(format!("{:?}", auth(dir.path())), "Token(..)");
    }

    #[test]
    fn the_env_never_carries_an_api_key_with_a_sign_in() {
        let dir = Path::new("/home/harness/.claude");
        for (auth, want) in [
            (
                Auth::Token("sk-ant-oat01-x".into()),
                Some("CLAUDE_CODE_OAUTH_TOKEN"),
            ),
            (Auth::SignIn, None),
        ] {
            let mut cmd = tokio::process::Command::new("claude");
            apply_env(&mut cmd, dir, &auth);
            let env = env_of(&cmd);
            for name in [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_PROFILE",
            ] {
                assert!(
                    env.contains(&(name.to_owned(), None)),
                    "{name} removed: {env:?}"
                );
            }
            assert!(env.contains(&(
                "CLAUDE_CONFIG_DIR".to_owned(),
                Some("/home/harness/.claude".to_owned())
            )));
            assert!(env.contains(&("DISABLE_AUTOUPDATER".to_owned(), Some("1".to_owned()))));
            let token = env
                .iter()
                .find(|(k, _)| k == "CLAUDE_CODE_OAUTH_TOKEN")
                .and_then(|(_, v)| v.clone());
            assert_eq!(token.is_some(), want.is_some(), "{auth:?}");
        }
        // Without a sign-in only the placeholder goes in; the edge sets the real key.
        let mut cmd = tokio::process::Command::new("claude");
        apply_env(&mut cmd, dir, &Auth::KeyAtEdge);
        assert!(env_of(&cmd).contains(&(
            "ANTHROPIC_API_KEY".to_owned(),
            Some(KEY_PLACEHOLDER.to_owned())
        )));
    }

    #[test]
    fn args_are_headless_stream_json_with_the_approval_tool() {
        let id = new_session_id();
        assert!(is_uuid(&id), "{id}");
        assert!(!is_uuid("not-a-uuid") && !is_uuid(&format!("{id}x")));
        let args = claude_args("acceptEdits", &id, false, "{}");
        let joined = args.join(" ");
        assert!(
            joined
                .starts_with("-p --input-format stream-json --output-format stream-json --verbose")
        );
        assert!(joined.contains("--permission-mode acceptEdits"));
        assert!(joined.contains(&format!("--permission-prompt-tool {APPROVE_TOOL}")));
        // The hub's read-only search asks nobody, and nothing else is allowed ahead.
        assert!(joined.contains(
            "--allowedTools mcp__fleet__context_search --strict-mcp-config --mcp-config {}"
        ));
        assert!(joined.ends_with(&format!("--session-id {id}")));
        assert!(
            claude_args("default", &id, true, "{}")
                .join(" ")
                .ends_with(&format!("--resume {id}"))
        );
        assert!(!joined.contains("--bare"), "bare mode ignores the sign-in");
        assert!(!joined.contains("dangerously"));
    }
}
