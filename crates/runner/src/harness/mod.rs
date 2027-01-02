//! Local harness discovery (PLAN-v2-ade.md §4.10 "Local environment"): which coding harnesses
//! this machine can run in ACP mode, the command that starts each one, and the hello
//! `capabilities` they add up to (tunnel.md §3.1).
//!
//! The spawn command inherits the runner's environment (logins such as `ANTHROPIC_API_KEY`
//! included). Nothing here copies, stores or logs credentials.
//!
//! - [`HARNESSES`]: the table of ACP entry points, data only;
//! - [`discover`]: finds them on `PATH`;
//! - [`capabilities`]: the hello `Capabilities` for what was found;
//! - [`spawn_command`]: the command that starts one in ACP mode;
//! - [`mcp`]: the local MCP servers a session is given.

pub mod mcp;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::host::HostMode;
use protocol::tunnel::Capabilities;

pub use self::mcp::local_mcp_servers;

/// One way to start a harness in ACP mode: an executable name and its fixed arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub program: &'static str,
    pub args: &'static [&'static str],
}

/// A harness and its ACP entry points, in preference order. The first one found wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Harness {
    pub name: &'static str,
    pub acp: &'static [Entry],
}

/// The ACP entry points, in the order the hello reports them (PLAN §4.10 and the list on
/// PLAN line 388). A new harness, or a changed invocation, is a row here.
///
/// Checked on 2026-10-29 (M2B-006a): each invocation below answered an ACP `initialize` with
/// `protocolVersion: 1`, except goose, which is still unconfirmed.
/// - claude: `claude-agent-acp` (npm `@agentclientprotocol/claude-agent-acp` 0.99.0, also published
///   as `@zed-industries/claude-agent-acp`); `claude-code-acp` (`@zed-industries/claude-code-acp`
///   0.16.2) is the older one.
/// - codex: `codex-acp` (npm `@zed-industries/codex-acp` 0.16.0).
/// - opencode: native `opencode acp` (npm `opencode-ai` 1.19.5).
/// - pi: `pi-acp` (npm `pi-acp` 0.0.34) or `pi-acpinator` (npm `pi-acpinator` 0.1.0).
/// - gemini: `gemini --acp` (npm `@google/gemini-cli` 0.66.0, where `--experimental-acp` is a
///   deprecated alias).
/// - goose: `goose acp`, not yet checked against a real binary.
/// - omp (oh-my-pi): native `omp acp` (npm `@oh-my-pi/pi-coding-agent` 19.6.1, needs Bun),
///   checked 2026-12-15 (M7-001): `protocolVersion: 1`, loadSession, session list/fork/resume/
///   close, MCP http+sse. It is first in the table, so `sm` picks it by default where it is
///   installed and Teumi is not (plan rev 7, D1; Teumi first since M4-009f, [`default_found`]).
/// - teumi (M4-009a): native `teumi acp` (Teumi 0.1.22, the `teumi` binary of the release's
///   `teumi-x86_64-unknown-linux-gnu.tar.gz`; howlerops/teumi crates/teumi-cli `Command::Acp`,
///   "Agent Client Protocol server for editors: JSON-RPC over stdio"), checked against the hub by
///   crates/hub/tests/context_teumi.rs. It takes the session's MCP servers since 0.1.16, and
///   `--allow` spares the person a question for each read-only search ([`CONTEXT_SEARCH_TOOL`]).
/// - claude-code (M4-008c): the unmodified `claude` binary itself, which has no ACP mode; the
///   runner drives it through `sm claude-acp` ([`crate::claude_code`]) on the cloud workspace
///   owner's own Claude sign-in. Offered in a sandbox only ([`discover_in`]): on a person's own
///   machine `claude` is their CLI, not a harness (the ACP adapters above are).
pub const HARNESSES: &[Harness] = &[
    Harness {
        name: "omp",
        acp: &[Entry {
            program: "omp",
            args: &["acp"],
        }],
    },
    Harness {
        name: "claude",
        acp: &[
            Entry {
                program: "claude-agent-acp",
                args: &[],
            },
            Entry {
                program: "claude-code-acp",
                args: &[],
            },
        ],
    },
    Harness {
        name: "codex",
        acp: &[Entry {
            program: "codex-acp",
            args: &[],
        }],
    },
    Harness {
        name: "opencode",
        acp: &[Entry {
            program: "opencode",
            args: &["acp"],
        }],
    },
    Harness {
        name: "pi",
        acp: &[
            Entry {
                program: "pi-acp",
                args: &[],
            },
            Entry {
                program: "pi-acpinator",
                args: &[],
            },
        ],
    },
    Harness {
        name: "gemini",
        acp: &[Entry {
            program: "gemini",
            args: &["--acp"],
        }],
    },
    Harness {
        name: "goose",
        acp: &[Entry {
            program: "goose",
            args: &["acp"],
        }],
    },
    Harness {
        name: "teumi",
        acp: &[Entry {
            program: "teumi",
            // Its rules otherwise ask before every tool of an MCP server. The first three only read
            // the idea its own task is about, and the hub answers them for no other (IDEA-003). The
            // next two change nothing on its page: a suggestion waits there for a person's yes, and a
            // comment is one more line that the idea's own people read (IDEA-046).
            args: &[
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
                CONTEXT_SEARCH_TOOL,
            ],
        }],
    },
    Harness {
        name: CLAUDE_CODE,
        acp: &[Entry {
            program: "claude",
            args: &[],
        }],
    },
];

/// The hub's read-only search of what is kept for the task's repos (CTX-004), as Claude Code and
/// Teumi name a tool of the [`mcp::FLEET_SERVER`]. It asks nobody: it only reads what every task on
/// the repo may.
pub const CONTEXT_SEARCH_TOOL: &str = "mcp__fleet__context_search";

/// The harness that runs the unmodified Claude Code on the workspace owner's sign-in (M4-008c).
pub const CLAUDE_CODE: &str = "claude-code";

/// The harness `sm` starts when none is named, where it is installed (M4-009f): Teumi, Laelaps's
/// own agent (howlerops/teumi), as the hub's and the app's default. A machine without Teumi
/// keeps the table's order ([`default_found`]).
pub const PREFERRED_DEFAULT: &str = "teumi";

/// The harness to start when none is named: [`PREFERRED_DEFAULT`] when it is among `found`, else
/// the first found in table order (omp first), else none.
pub fn default_found(found: &[Found]) -> Option<&Found> {
    found
        .iter()
        .find(|f| f.harness == PREFERRED_DEFAULT)
        .or_else(|| found.first())
}

/// A harness found on this machine: the command and arguments that start it in ACP mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub harness: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Finds each harness of [`HARNESSES`] on `path_env`, then in `home/.local/bin` (the per-user
/// bin dir the Claude and uv installers use). Within a harness, the first candidate in
/// preference order wins; for one candidate, the first directory wins. Symlinks count as their
/// target, and a file must have an execute bit to count. Empty `PATH` entries are skipped.
/// The result is in table order.
pub fn discover(path_env: &OsStr, home: &Path) -> Vec<Found> {
    discover_in(crate::host::mode(), path_env, home)
}

/// [`discover`] for an explicit host mode: [`CLAUDE_CODE`] is found in a sandbox only.
pub fn discover_in(mode: HostMode, path_env: &OsStr, home: &Path) -> Vec<Found> {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    if !home.as_os_str().is_empty() {
        dirs.push(home.join(".local/bin"));
    }
    HARNESSES
        .iter()
        .filter(|harness| harness.name != CLAUDE_CODE || mode == HostMode::Sandbox)
        .filter_map(|harness| {
            harness.acp.iter().find_map(|entry| {
                dirs.iter()
                    .map(|dir| dir.join(entry.program))
                    .find(|path| is_executable(path))
                    .map(|program| Found {
                        harness: harness.name,
                        program,
                        args: entry.args.iter().map(|arg| (*arg).to_owned()).collect(),
                    })
            })
        })
        .collect()
}

/// The hello `Capabilities` (tunnel.md §3.1) for `found`: harness names in table order whatever
/// order `found` is in, the spawn modes `sm rc` supports, and `max_sessions`.
pub fn capabilities(found: &[Found], max_sessions: u32) -> Capabilities {
    let harnesses = HARNESSES
        .iter()
        .filter(|harness| found.iter().any(|f| f.harness == harness.name))
        .map(|harness| harness.name.to_owned())
        .collect();
    Capabilities {
        host_mode: crate::host::mode().as_str().to_owned(),
        harnesses,
        max_sessions,
        spawn: vec!["same_dir".to_owned(), "worktree".to_owned()],
        // A task may ask for ".", the folder this runs in (IDEA-005; server/router.rs), and a PDF comes
        // to its agent with its words (IDEA-021; sidecar's bridge/readable.rs).
        // `child_dispatch`: a delegated child's dispatch names its parent (crate::pulls).
        // `dispatch_again`: a dispatch sent again after a restart is refused for a thread this
        // runner has no record of (server/router.rs).
        // `launch_branch`: a workspace started ahead of its task takes the task's work branch
        // (crate::launch_branch).
        features: [
            "workspace_here",
            "reads_files",
            "steers",
            "child_dispatch",
            "picks",
            "dispatch_again",
            crate::launch_branch::FEATURE,
        ]
        .map(str::to_owned)
        .to_vec(),
        relays: Vec::new(),
    }
}

/// `teumi:0.1.19`, a feature of the hello: which Teumi this machine has, as `teumi --version` says it.
/// The hub asks about ideas only from a version whose questions name what they are about (IDEA-005).
/// None without Teumi, or when it does not say within five seconds.
pub async fn teumi_feature(found: &[Found]) -> Option<String> {
    let teumi = found.iter().find(|f| f.harness == "teumi")?;
    let said = tokio::process::Command::new(&teumi.program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let said = tokio::time::timeout(std::time::Duration::from_secs(5), said)
        .await
        .ok()?
        .ok()?;
    let version = crate::claude_code::plan::claude_version(&String::from_utf8_lossy(&said.stdout))?;
    Some(format!("teumi:{version}"))
}

/// The command that starts `found` in ACP mode in `cwd`. The environment is inherited as it is:
/// nothing is cleared and nothing is copied in, so credentials such as `ANTHROPIC_API_KEY` reach
/// the harness and never appear in a config file or a log line.
///
/// In sandbox mode (`sm --host sandbox`) the harness runs as the `harness` user through
/// `sudo -n`, with that user's home; see [`spawn_command_in`].
pub fn spawn_command(found: &Found, cwd: &Path) -> Command {
    spawn_command_in(crate::host::mode(), found, cwd)
}

/// Claude Code's config directory for the harnesses `sm` drives in a cloud workspace (M4-008b,
/// docs/ops/harness-login.md). It is not `~harness/.claude`, where the person's own sign-in to
/// Claude Code lands when they log in in the workspace terminal: a harness the runner drives
/// (the ACP adapter is built on the Agent SDK) works with the workspace's model key, never with
/// that person's Claude subscription, so it is pointed away from the sign-in. Its sessions are in
/// the workspace's sleep backup (workers/workspace SLEEP_DIRS, M1A-017a), never in a checkpoint
/// or a copy.
pub const DRIVEN_CLAUDE_CONFIG_DIR: &str = "/home/harness/.config/laelaps/claude-driven";

/// The Codex home of the `harness` user in a cloud workspace (M4-009a): where `codex login` in
/// the workspace terminal keeps its sign-in (`auth.json`) and where `codex-acp` reads it. In the
/// workspace's sleep backup (workers/workspace SLEEP_DIRS), never in a checkpoint or a copy.
pub const HARNESS_CODEX_HOME: &str = "/home/harness/.codex";

/// The variable Claude Code takes a long-lived token from (M4-008c). Only [`CLAUDE_CODE`] may
/// see it, and only from its own token file ([`crate::claude_code`]); every other harness has it
/// removed from its environment, so no other agent runs on the owner's Claude plan.
pub const CLAUDE_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// The extra environment of a harness the runner drives in a cloud workspace (M4-009a): each
/// agent's state under the `harness` user's home (`sudo -H` makes it `HOME`), where its sign-in
/// in the workspace terminal landed. Codex takes `CODEX_HOME`; omp keeps `~/.omp` and Teumi
/// `~/.teumi` and `~/.config/teumi` under `HOME` with nothing set. Teumi defaults to its
/// Anthropic provider, which in a workspace would mean a Claude login it must never have, so it
/// is pointed at the ChatGPT sign-in (`TEUMI_DEFAULT_PROVIDER`, teumi-cli config.rs). With a Claude
/// API key at the edge, omp and Teumi get [`sandbox_env_for`] instead (M4-009d).
///
/// `claude` (the ACP adapter on the Agent SDK, M1A-017a) runs on the workspace's model key at
/// the edge, never on a sign-in: `ANTHROPIC_API_KEY` is the placeholder
/// [`crate::claude_code::KEY_PLACEHOLDER`], which the outbound handler replaces with the bound key
/// on `api.anthropic.com`, plus Claude Code's no-self-update and no-optional-traffic settings.
pub fn sandbox_env(harness: &str) -> &'static [(&'static str, &'static str)] {
    match harness {
        "claude" => &[
            ("ANTHROPIC_API_KEY", crate::claude_code::KEY_PLACEHOLDER),
            ("DISABLE_AUTOUPDATER", "1"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ],
        "codex" => &[("CODEX_HOME", HARNESS_CODEX_HOME)],
        "teumi" => &[
            ("TEUMI_DEFAULT_PROVIDER", "chatgpt"),
            ("ANTHROPIC_BASE_URL", TEUMI_ANTHROPIC_BASE_URL),
        ],
        _ => &[],
    }
}

/// Where Teumi sends Claude requests in a cloud workspace (M4-014c): plain HTTP to the workspace's
/// own outbound handler, which sends them on as HTTPS (`UPGRADE_TO_HTTPS` in
/// workers/workspace/src/outbound.ts). Teumi's TLS client (rustls) does not complete a handshake
/// with the workspace's HTTPS intercept, while curl, Node and git do; plain HTTP to the handler
/// stays on the machine.
pub const TEUMI_ANTHROPIC_BASE_URL: &str = "http://api.anthropic.com";
/// Tells Teumi that the workspace's outbound filter decides what it may reach (Dec 29).
pub const TEUMI_EGRESS_FILTERED_ENV: &str = "TEUMI_EGRESS_FILTERED";

/// The harness user's kept tools folder in a cloud workspace (M4-012a; the Workspace Worker's
/// `HARNESS_KEPT_TOOLS_DIR`, in its sleep backup): installers put what an agent or the person
/// installs there ([`HARNESS_TOOLS_ENV`]), so it comes back after sleep and wake.
pub const HARNESS_KEPT_TOOLS_DIR: &str = "/home/harness/.local";

/// The harness user's PATH in a cloud workspace: the kept tools' `bin/` first, then the image's
/// own (images/workspace/Dockerfile `ENV PATH`). Set through `env` after `sudo`, whose
/// `secure_path` would otherwise replace it. Never the runner's own PATH: the folder is the
/// harness user's to write.
pub const HARNESS_PATH: &str = "/home/harness/.local/bin:/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Where installers put things for the harness user in a cloud workspace (M4-012a): npm's
/// global prefix, Bun's global installs (its cache stays out), `cargo install`'s root; and a
/// CARGO_HOME the harness user can write (the image's /opt/cargo is read-only to it), not kept.
pub const HARNESS_TOOLS_ENV: &[(&str, &str)] = &[
    ("NPM_CONFIG_PREFIX", HARNESS_KEPT_TOOLS_DIR),
    ("BUN_INSTALL", HARNESS_KEPT_TOOLS_DIR),
    ("BUN_INSTALL_CACHE_DIR", "/home/harness/.cache/bun"),
    ("CARGO_INSTALL_ROOT", HARNESS_KEPT_TOOLS_DIR),
    ("CARGO_HOME", "/home/harness/.cargo"),
];

/// The variable the hub names, at every start and wake of a cloud workspace, the model keys its
/// outbound handler injects (M4-009d, `workspaces::claude_key::EDGE_KEYS_ENV` in the hub): a
/// comma-separated list of providers, `anthropic` for a Claude API key bound on
/// `api.anthropic.com`. It names a provider, never holds a key.
pub const EDGE_KEYS_ENV: &str = "SM_EDGE_KEYS";

/// The model keys a cloud workspace's outbound handler injects ([`EDGE_KEYS_ENV`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EdgeKeys {
    /// A Claude API key bound on `api.anthropic.com` (M4-009d). The hub refuses it beside the
    /// Claude plan's sign-in (`login_from`), so a workspace with it runs on the key alone.
    pub anthropic: bool,
    /// M7-017: the workspace runs Teumi on its built-in test model (`SM_TEST_MODEL=1`, set by
    /// the hub for a test-model workspace): no model, no sign-in, nothing paid.
    pub test_model: bool,
}

/// The variable the hub sets for a test-model workspace (M7-017, `workspaces::repos` there).
pub const TEST_MODEL_ENV: &str = "SM_TEST_MODEL";

impl EdgeKeys {
    /// Reads the list: unknown entries and blanks are ignored.
    pub fn parse(value: &str) -> Self {
        Self {
            anthropic: value.split(',').any(|entry| entry.trim() == "anthropic"),
            test_model: false,
        }
    }

    /// [`EdgeKeys::parse`] of this process's [`EDGE_KEYS_ENV`]; none when it is unset.
    pub fn from_env() -> Self {
        let mut keys: Self = std::env::var(EDGE_KEYS_ENV)
            .map(|value| Self::parse(&value))
            .unwrap_or_default();
        keys.test_model = std::env::var(TEST_MODEL_ENV).is_ok_and(|value| value == "1");
        keys
    }
}

/// The model oh-my-pi runs with a Claude API key at the edge (M4-009d): omp 19.6.1's own default
/// for its `anthropic` provider (pi-catalog compat/rules/providers/anthropic.kdl `default-model`).
/// Named on its command line (`--model`), so a ChatGPT sign-in in the same workspace never wins
/// omp's own pick of a model.
pub const OMP_ANTHROPIC_MODEL: &str = "anthropic/claude-opus-5-5";

/// Variables that would put another Anthropic credential or endpoint ahead of the placeholder key:
/// omp reads `ANTHROPIC_OAUTH_TOKEN` before `ANTHROPIC_API_KEY` (pi-ai registry/hooks/env.ts),
/// and both agents take `ANTHROPIC_BASE_URL`. Removed from omp and Teumi in key mode.
pub const ANTHROPIC_OVERRIDE_ENV: [&str; 3] = [
    "ANTHROPIC_OAUTH_TOKEN",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
];

/// [`sandbox_env`] in a workspace whose outbound handler holds `keys` (M4-009d). With a Claude API
/// key bound on `api.anthropic.com`, oh-my-pi and Teumi run Claude models on it: each gets
/// `ANTHROPIC_API_KEY` = [`crate::claude_code::KEY_PLACEHOLDER`], which the outbound handler
/// replaces with the bound key (an API key, sent as `x-api-key`: the placeholder is not shaped
/// like a Claude OAuth token, `sk-ant-oat`, so neither agent takes its Claude Code sign-in path),
/// and Teumi is pointed at its `anthropic` provider instead of `chatgpt`. Every other harness, and
/// every harness without the key, gets [`sandbox_env`] as before.
pub fn sandbox_env_for(harness: &str, keys: EdgeKeys) -> &'static [(&'static str, &'static str)] {
    match harness {
        "omp" if keys.anthropic => &[("ANTHROPIC_API_KEY", crate::claude_code::KEY_PLACEHOLDER)],
        "teumi" if keys.anthropic => &[
            ("ANTHROPIC_API_KEY", crate::claude_code::KEY_PLACEHOLDER),
            ("TEUMI_DEFAULT_PROVIDER", "anthropic"),
            ("ANTHROPIC_BASE_URL", TEUMI_ANTHROPIC_BASE_URL),
        ],
        _ => sandbox_env(harness),
    }
}

/// The arguments a harness gets after its ACP entry's own in a workspace whose outbound handler
/// holds `keys` (M4-009d): `omp acp --model` [`OMP_ANTHROPIC_MODEL`] with a Claude API key, else
/// none. Teumi needs none: its `anthropic` provider's default model is Claude's
/// (teumi-core `EngineConfig::default`).
pub fn sandbox_args(harness: &str, keys: EdgeKeys) -> &'static [&'static str] {
    match harness {
        "omp" if keys.anthropic => &["--model", OMP_ANTHROPIC_MODEL],
        _ => &[],
    }
}

/// [`spawn_command`] for an explicit host mode. In [`HostMode::Sandbox`] the command is
/// `sudo -n -E -H -u harness -- /usr/bin/env PATH=<HARNESS_PATH> <program> <args>`: `-n` never
/// prompts, `-E` keeps the environment (the sandbox's machine credential was removed from it at
/// start, see [`crate::host::take_sandbox_env`]), `-H` gives the harness its own home and `env`
/// gives it [`HARNESS_PATH`], with the kept tools first ([`HARNESS_TOOLS_ENV`]). The machine
/// credential's variable is removed from the child's environment as well, in case it came back,
/// and `CLAUDE_CONFIG_DIR` is [`DRIVEN_CLAUDE_CONFIG_DIR`], away from a Claude sign-in.
///
/// [`CLAUDE_CODE`] is started as `sm claude-acp --claude <claude>` (this program, see
/// [`crate::claude_code`]), with `CLAUDE_CONFIG_DIR` the owner's own Claude Code config dir
/// ([`crate::claude_code::CONFIG_DIR`]): it is the harness that runs on the owner's sign-in.
/// Every other harness gets [`sandbox_env`] and has [`CLAUDE_TOKEN_ENV`] removed.
pub fn spawn_command_in(mode: HostMode, found: &Found, cwd: &Path) -> Command {
    spawn_command_with(mode, found, cwd, EdgeKeys::from_env())
}

/// [`spawn_command_in`] with the workspace's model keys at the edge given ([`EdgeKeys`]): in a
/// sandbox, a harness gets [`sandbox_env_for`] and [`sandbox_args`] for them, and in key mode omp
/// and Teumi have [`ANTHROPIC_OVERRIDE_ENV`] removed. On a person's own machine `keys` changes
/// nothing.
pub fn spawn_command_with(mode: HostMode, found: &Found, cwd: &Path, keys: EdgeKeys) -> Command {
    let (program, args, config_dir): (std::ffi::OsString, Vec<std::ffi::OsString>, &str) =
        if found.harness == CLAUDE_CODE {
            let sm = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sm"));
            (
                sm.into_os_string(),
                vec![
                    "claude-acp".into(),
                    "--claude".into(),
                    found.program.clone().into_os_string(),
                ],
                crate::claude_code::CONFIG_DIR,
            )
        } else if mode == HostMode::Sandbox
            && !keys.anthropic
            && !(keys.test_model && found.harness == "teumi")
            && matches!(found.harness, "omp" | "teumi")
        {
            // The setup token, when the workspace holds one, is read by `sm claude-plan` as the
            // harness user (M4-009e). With no token file the harness starts as it is, on ChatGPT.
            let sm = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sm"));
            let mut args = vec![
                "claude-plan".into(),
                "--".into(),
                found.program.clone().into(),
            ];
            args.extend(found.args.iter().map(Into::into));
            (sm.into_os_string(), args, DRIVEN_CLAUDE_CONFIG_DIR)
        } else {
            (
                found.program.clone().into_os_string(),
                found.args.iter().map(Into::into).collect(),
                DRIVEN_CLAUDE_CONFIG_DIR,
            )
        };
    let mut cmd = match mode {
        HostMode::Local => {
            let mut cmd = Command::new(&program);
            cmd.args(&args);
            cmd
        }
        HostMode::Sandbox => {
            let mut cmd = Command::new("sudo");
            cmd.args(["-n", "-E", "-H", "-u", crate::host::HARNESS_USER, "--"])
                .arg("/usr/bin/env")
                .arg(format!("PATH={HARNESS_PATH}"));
            // Dec 29: Teumi 0.1.21 no longer ends a message at 2,000,000 tokens; `sm teumi-limit`
            // keeps that limit for cloud tasks, or the person's own lower one (crate::teumi_limit).
            if found.harness == "teumi" {
                let sm = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sm"));
                cmd.arg(sm).args(["teumi-limit", "--"]);
            }
            cmd.arg(&program)
                .args(&args)
                .env_remove(crate::host::MACHINE_CREDENTIAL_ENV)
                .env("CLAUDE_CONFIG_DIR", config_dir)
                .envs(HARNESS_TOOLS_ENV.iter().copied());
            if found.harness != CLAUDE_CODE {
                cmd.args(sandbox_args(found.harness, keys));
                cmd.env_remove(CLAUDE_TOKEN_ENV);
                if keys.anthropic && matches!(found.harness, "omp" | "teumi") {
                    for name in ANTHROPIC_OVERRIDE_ENV {
                        cmd.env_remove(name);
                    }
                }
                cmd.envs(sandbox_env_for(found.harness, keys).iter().copied());
                // M7-017: a test-model workspace runs Teumi on its built-in test model.
                if keys.test_model && found.harness == "teumi" {
                    cmd.env("TEUMI_DEFAULT_PROVIDER", "mock");
                }
                // Dec 29: in a cloud workspace every name resolves to the outbound filter's
                // address, which Teumi's fetch tool would take for a private one. The filter
                // decides what Teumi may reach, so Teumi skips only that one look; addresses and
                // names in a URL stay refused. Never on a person's own computer.
                if found.harness == "teumi" {
                    cmd.env(TEUMI_EGRESS_FILTERED_ENV, "1");
                }
            }
            cmd
        }
    };
    cmd.current_dir(cwd);
    cmd
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // `metadata` follows symlinks; a dangling one fails here and is skipped.
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}
