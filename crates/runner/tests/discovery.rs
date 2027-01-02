//! Local harness discovery, the spawn environment and local MCP passthrough (M2B-006).
//! Fake PATHs of temp dirs with stub executables: no real harness is needed.
#![cfg(unix)]

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use protocol::acp::{McpCapabilities, McpServer};
use runner::harness::mcp::Env;
use runner::harness::{self, Found};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Writes `body` to `dir/name` with `mode`.
fn write_file(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

/// An executable stub that does nothing.
fn stub(dir: &Path, name: &str) -> PathBuf {
    write_file(dir, name, "#!/bin/sh\nexit 0\n", 0o755)
}

fn path_env(dirs: &[&Path]) -> OsString {
    std::env::join_paths(dirs).unwrap()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// (harness, program file name, args) for each found harness, in order.
fn summary(found: &[Found]) -> Vec<(&'static str, String, Vec<String>)> {
    found
        .iter()
        .map(|f| {
            (
                f.harness,
                f.program
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                f.args.clone(),
            )
        })
        .collect()
}

fn all_adapters(dir: &Path) {
    for name in [
        "omp",
        "claude-agent-acp",
        "codex-acp",
        "opencode",
        "pi-acp",
        "gemini",
        "goose",
    ] {
        stub(dir, name);
    }
}

#[test]
fn none_found_when_path_is_empty() {
    let home = TempDir::new().unwrap();
    let found = harness::discover(OsStr::new(""), home.path());
    assert!(found.is_empty());
    assert!(harness::capabilities(&found, 32).harnesses.is_empty());
}

#[test]
fn finds_all_seven_harnesses_with_their_acp_invocation() {
    let bin = TempDir::new().unwrap();
    all_adapters(bin.path());
    let home = TempDir::new().unwrap();

    let found = harness::discover(&path_env(&[bin.path()]), home.path());

    assert_eq!(
        summary(&found),
        vec![
            ("omp", "omp".to_owned(), strings(&["acp"])),
            ("claude", "claude-agent-acp".to_owned(), strings(&[])),
            ("codex", "codex-acp".to_owned(), strings(&[])),
            ("opencode", "opencode".to_owned(), strings(&["acp"])),
            ("pi", "pi-acp".to_owned(), strings(&[])),
            ("gemini", "gemini".to_owned(), strings(&["--acp"])),
            ("goose", "goose".to_owned(), strings(&["acp"])),
        ]
    );
    assert!(found.iter().all(|f| f.program.parent() == Some(bin.path())));
}

#[test]
fn cli_without_its_acp_adapter_is_not_a_harness() {
    // `claude` and `codex` are CLIs with no ACP mode of their own: the adapter is required.
    let bin = TempDir::new().unwrap();
    stub(bin.path(), "claude");
    stub(bin.path(), "codex");
    stub(bin.path(), "opencode");
    let home = TempDir::new().unwrap();

    let found = harness::discover(&path_env(&[bin.path()]), home.path());

    assert_eq!(
        summary(&found),
        vec![("opencode", "opencode".to_owned(), strings(&["acp"]))]
    );
}

#[test]
fn preferred_adapter_name_wins_within_a_harness() {
    let bin = TempDir::new().unwrap();
    stub(bin.path(), "claude-code-acp");
    stub(bin.path(), "claude-agent-acp");
    let home = TempDir::new().unwrap();

    let found = harness::discover(&path_env(&[bin.path()]), home.path());

    assert_eq!(
        summary(&found),
        vec![("claude", "claude-agent-acp".to_owned(), strings(&[]))]
    );
}

#[test]
fn first_path_directory_wins() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let first_goose = stub(first.path(), "goose");
    stub(second.path(), "goose");
    let home = TempDir::new().unwrap();

    let found = harness::discover(&path_env(&[first.path(), second.path()]), home.path());

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].program, first_goose);
}

#[test]
fn non_executable_file_is_ignored() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    write_file(first.path(), "goose", "#!/bin/sh\nexit 0\n", 0o644);
    let home = TempDir::new().unwrap();

    let none = harness::discover(&path_env(&[first.path()]), home.path());
    assert!(
        none.is_empty(),
        "a file without the execute bit is not a harness"
    );

    // The same name, executable, further down PATH is the one found.
    let real = stub(second.path(), "goose");
    let found = harness::discover(&path_env(&[first.path(), second.path()]), home.path());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].program, real);
}

#[test]
fn symlink_is_followed_and_dangling_symlink_is_ignored() {
    let target_dir = TempDir::new().unwrap();
    let link_dir = TempDir::new().unwrap();
    let target = stub(target_dir.path(), "goose");
    symlink(&target, link_dir.path().join("goose")).unwrap();
    // A dangling `opencode` link must not hide a real one further down PATH.
    symlink(
        target_dir.path().join("missing"),
        link_dir.path().join("opencode"),
    )
    .unwrap();
    let real_opencode = stub(target_dir.path(), "opencode");
    let home = TempDir::new().unwrap();

    let found = harness::discover(
        &path_env(&[link_dir.path(), target_dir.path()]),
        home.path(),
    );

    assert_eq!(
        summary(&found),
        vec![
            ("opencode", "opencode".to_owned(), strings(&["acp"])),
            ("goose", "goose".to_owned(), strings(&["acp"])),
        ]
    );
    assert_eq!(found[0].program, real_opencode);
    assert_eq!(found[1].program, link_dir.path().join("goose"));
}

#[test]
fn per_user_bin_dir_is_searched_after_path() {
    let home = TempDir::new().unwrap();
    let local_bin = home.path().join(".local/bin");
    let installed = stub(&local_bin, "claude-agent-acp");

    let found = harness::discover(OsStr::new(""), home.path());

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].program, installed);
}

#[test]
fn capabilities_match_the_hello_in_tunnel_spec() {
    let bin = TempDir::new().unwrap();
    stub(bin.path(), "claude-agent-acp");
    stub(bin.path(), "opencode");
    let home = TempDir::new().unwrap();
    let found = harness::discover(&path_env(&[bin.path()]), home.path());

    let caps = serde_json::to_value(harness::capabilities(&found, 32)).unwrap();

    // tunnel.md §3.1 hello: the runner advertises nothing it does not
    // ship yet.
    assert_eq!(
        caps,
        json!({
            "host_mode": "local",
            "harnesses": ["claude", "opencode"],
            "max_sessions": 32,
            "spawn": ["same_dir", "worktree"],
            "features": ["workspace_here", "reads_files", "steers", "child_dispatch", "picks", "dispatch_again", "launch_branch"]
        })
    );
}

#[test]
fn harness_names_are_in_table_order_whatever_order_discovery_gave() {
    let bin = TempDir::new().unwrap();
    all_adapters(bin.path());
    let home = TempDir::new().unwrap();
    let mut found = harness::discover(&path_env(&[bin.path()]), home.path());
    found.reverse();

    let caps = harness::capabilities(&found, 4);

    assert_eq!(
        caps.harnesses,
        [
            "omp", "claude", "codex", "opencode", "pi", "gemini", "goose"
        ]
    );
    assert_eq!(caps.max_sessions, 4);
}

#[test]
fn spawn_inherits_the_environment_and_passes_the_acp_args() {
    // SAFETY: a fake key set once, before this test spawns anything; only this test reads it.
    unsafe { std::env::set_var("ANTHROPIC_API_KEY", "sk-test-inherit") };
    let dir = TempDir::new().unwrap();
    let script = write_file(
        dir.path(),
        "stub-harness",
        "#!/bin/sh\n\
         printf 'key=%s\\n' \"$ANTHROPIC_API_KEY\"\n\
         printf 'home=%s\\n' \"$HOME\"\n\
         printf 'path=%s\\n' \"$PATH\"\n\
         printf 'cwd=%s\\n' \"$(pwd -P)\"\n\
         printf 'args=%s\\n' \"$*\"\n",
        0o755,
    );
    let found = Found {
        harness: "opencode",
        program: script,
        args: strings(&["acp"]),
    };

    let mut cmd: Command = harness::spawn_command(&found, dir.path());
    // The key is inherited, not copied into the command.
    assert!(
        cmd.get_envs()
            .all(|(k, _)| k.to_str() != Some("ANTHROPIC_API_KEY"))
    );
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();

    let expected_home = std::env::var("HOME").unwrap_or_default();
    let expected_path = std::env::var("PATH").unwrap_or_default();
    let expected_cwd = fs::canonicalize(dir.path()).unwrap();
    assert!(stdout.contains("key=sk-test-inherit\n"), "{stdout}");
    assert!(
        stdout.contains(&format!("home={expected_home}\n")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("path={expected_path}\n")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("cwd={}\n", expected_cwd.display())),
        "{stdout}"
    );
    assert!(stdout.contains("args=acp\n"), "{stdout}");
}

fn server_json(server: &McpServer) -> Value {
    serde_json::to_value(server).unwrap()
}

#[test]
fn local_mcp_servers_merge_claude_sources_in_precedence_order() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let project_key = project.path().to_string_lossy().into_owned();
    fs::write(
        home.path().join(".claude.json"),
        json!({
            "mcpServers": {
                "fs": {"command": "/usr/bin/fs-mcp", "args": ["--root", "/home/u"], "env": {"FS_TOKEN": "user-level"}},
                "github": {"type": "http", "url": "https://mcp.example.test/mcp", "headers": {"Authorization": "Bearer hdr-value"}}
            },
            "projects": {
                project_key: {"mcpServers": {"local-only": {"command": "/opt/local-mcp", "args": []}}}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        project.path().join(".mcp.json"),
        json!({
            "mcpServers": {
                "fs": {"command": "/work/fs-mcp"},
                "search": {"type": "stdio", "command": "/opt/search", "args": ["-v"], "env": {"SEARCH_KEY": "search-value"}},
                "legacy": {"type": "sse", "url": "https://sse.example.test"},
                "broken": {"command": 5}
            }
        })
        .to_string(),
    )
    .unwrap();

    let caps = McpCapabilities::new().http(true);
    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &caps, &Env::new())
            .unwrap();

    let names: Vec<String> = servers
        .iter()
        .map(|s| server_json(s)["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["fs", "github", "local-only", "search"]);
    assert_eq!(
        server_json(&servers[0]),
        json!({"name": "fs", "command": "/work/fs-mcp", "args": [], "env": []}),
        "the project .mcp.json entry replaces the user-level one of the same name"
    );
    assert_eq!(
        server_json(&servers[1]),
        json!({
            "type": "http",
            "name": "github",
            "url": "https://mcp.example.test/mcp",
            "headers": [{"name": "Authorization", "value": "Bearer hdr-value"}]
        })
    );
    assert_eq!(
        server_json(&servers[2]),
        json!({"name": "local-only", "command": "/opt/local-mcp", "args": [], "env": []})
    );
    assert_eq!(
        server_json(&servers[3]),
        json!({
            "name": "search",
            "command": "/opt/search",
            "args": ["-v"],
            "env": [{"name": "SEARCH_KEY", "value": "search-value"}]
        })
    );
}

#[test]
fn user_level_servers_come_through_when_the_project_has_none() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    fs::write(
        home.path().join(".claude.json"),
        json!({"mcpServers": {"fs": {"command": "/usr/bin/fs-mcp", "env": {"FS_TOKEN": "user-level"}}}})
            .to_string(),
    )
    .unwrap();

    let caps = McpCapabilities::new();
    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &caps, &Env::new())
            .unwrap();

    assert_eq!(
        server_json(&servers[0]),
        json!({
            "name": "fs",
            "command": "/usr/bin/fs-mcp",
            "args": [],
            "env": [{"name": "FS_TOKEN", "value": "user-level"}]
        })
    );
}

#[test]
fn missing_config_files_mean_no_servers() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let servers = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new(),
        &Env::new(),
    )
    .unwrap();
    assert!(servers.is_empty());
}

#[test]
fn malformed_config_is_an_error_that_does_not_show_its_values() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    fs::write(
        project.path().join(".mcp.json"),
        r#"{"mcpServers": {"x": {"env": {"KEY": "sekrit-value"}}"#,
    )
    .unwrap();

    let err = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new(),
        &Env::new(),
    )
    .unwrap_err();

    let text = format!("{err:#}");
    assert!(text.contains(".mcp.json"), "{text}");
    assert!(!text.contains("sekrit-value"), "{text}");
}

/// The fake runner environment: `PATH` is only the given directories.
fn fake_env(path_dirs: &[&Path], extra: &[(&str, &str)]) -> Env {
    let mut env = Env::new();
    env.insert(
        "PATH".to_owned(),
        path_env(path_dirs).to_string_lossy().into_owned(),
    );
    for (k, v) in extra {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    env
}

/// A home and project with `servers` as the project's `.mcp.json` `mcpServers`.
fn project_with(servers: Value) -> (TempDir, TempDir) {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    fs::write(
        project.path().join(".mcp.json"),
        json!({"mcpServers": servers}).to_string(),
    )
    .unwrap();
    (home, project)
}

fn all_caps() -> McpCapabilities {
    McpCapabilities::new().http(true).sse(true)
}

#[test]
fn bare_stdio_command_resolves_against_the_fake_path() {
    let root = TempDir::new().unwrap();
    let bin1 = root.path().join("bin1");
    let bin2 = root.path().join("bin2");
    let npx = stub(&bin1, "npx");
    let uvx = stub(&bin2, "uvx");
    let (home, project) = project_with(json!({
        "web": {"command": "npx", "args": ["-y", "web-mcp"]},
        "tools": {"command": "uvx"}
    }));
    let env = fake_env(&[&bin1, &bin2], &[]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0]),
        json!({
            "name": "tools",
            "command": uvx.to_string_lossy(),
            "args": [],
            "env": []
        })
    );
    assert_eq!(
        server_json(&servers[1]),
        json!({
            "name": "web",
            "command": npx.to_string_lossy(),
            "args": ["-y", "web-mcp"],
            "env": []
        })
    );
}

#[test]
fn bare_command_skips_non_executable_files_and_keeps_searching_path() {
    let root = TempDir::new().unwrap();
    let bin1 = root.path().join("bin1");
    let bin2 = root.path().join("bin2");
    write_file(&bin1, "npx", "not a program", 0o644);
    let npx = stub(&bin2, "npx");
    let (home, project) = project_with(json!({"web": {"command": "npx"}}));
    let env = fake_env(&[&bin1, &bin2], &[]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0])["command"],
        json!(npx.to_string_lossy())
    );
}

#[test]
fn absolute_command_is_kept_without_a_path_lookup() {
    let (home, project) = project_with(json!({
        "fs": {"command": "/nonexistent/fs-mcp", "args": ["--root", "/srv"]}
    }));
    let env = fake_env(&[], &[]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0]),
        json!({
            "name": "fs",
            "command": "/nonexistent/fs-mcp",
            "args": ["--root", "/srv"],
            "env": []
        })
    );
}

#[test]
fn unresolvable_command_skips_only_that_server() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    stub(&bin, "npx");
    let (home, project) = project_with(json!({
        "lost": {
            "command": "missing-tool",
            "args": ["--token", "sekrit-arg"],
            "env": {"KEY": "sekrit-value"}
        },
        "kept": {"command": "/opt/kept"}
    }));
    let env = fake_env(&[&bin], &[]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    let names: Vec<String> = servers
        .iter()
        .map(|s| server_json(s)["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["kept"]);
}

#[test]
fn relative_command_paths_and_empty_commands_are_skipped() {
    let (home, project) = project_with(json!({
        "dotted": {"command": "./bin/tool"},
        "nested": {"command": "bin/tool"},
        "empty": {"command": ""},
        "kept": {"command": "/opt/kept"}
    }));
    let env = fake_env(&[], &[]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    let names: Vec<String> = servers
        .iter()
        .map(|s| server_json(s)["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["kept"]);
}

#[test]
fn sse_entries_need_the_agent_to_advertise_sse() {
    let (home, project) = project_with(json!({
        "feed": {
            "type": "sse",
            "url": "https://sse.example.test/sse",
            "headers": {"Authorization": "Bearer sse-hdr"}
        }
    }));
    let env = fake_env(&[], &[]);

    let without = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new().http(true),
        &env,
    )
    .unwrap();
    assert!(
        without.is_empty(),
        "sse must be skipped without mcp_capabilities.sse"
    );

    let with = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new().sse(true),
        &env,
    )
    .unwrap();
    assert_eq!(
        server_json(&with[0]),
        json!({
            "type": "sse",
            "name": "feed",
            "url": "https://sse.example.test/sse",
            "headers": [{"name": "Authorization", "value": "Bearer sse-hdr"}]
        })
    );
}

#[test]
fn http_entries_need_the_agent_to_advertise_http() {
    let (home, project) = project_with(json!({
        "web": {"type": "http", "url": "https://mcp.example.test/mcp"}
    }));
    let env = fake_env(&[], &[]);

    let without = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new().sse(true),
        &env,
    )
    .unwrap();
    assert!(
        without.is_empty(),
        "http must be skipped without mcp_capabilities.http"
    );

    let with = runner::harness::local_mcp_servers(
        home.path(),
        project.path(),
        &McpCapabilities::new().http(true),
        &env,
    )
    .unwrap();
    assert_eq!(server_json(&with[0])["type"], json!("http"));
}

#[test]
fn var_references_expand_in_command_args_env_url_and_headers() {
    let (home, project) = project_with(json!({
        "fs": {
            "command": "${TOOLS}/fs-mcp",
            "args": ["${ARG}", "${ROOT}"],
            "env": {"FS_TOKEN": "${TOKEN}"}
        },
        "remote": {
            "type": "http",
            "url": "https://${HOST}/mcp",
            "headers": {"Authorization": "Bearer ${TOKEN}"}
        }
    }));
    let env = fake_env(
        &[],
        &[
            ("TOOLS", "/opt/tools"),
            ("ARG", "--root"),
            ("ROOT", "/home/u"),
            ("TOKEN", "tok-123"),
            ("HOST", "mcp.example.test"),
        ],
    );

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0]),
        json!({
            "name": "fs",
            "command": "/opt/tools/fs-mcp",
            "args": ["--root", "/home/u"],
            "env": [{"name": "FS_TOKEN", "value": "tok-123"}]
        })
    );
    assert_eq!(
        server_json(&servers[1]),
        json!({
            "type": "http",
            "name": "remote",
            "url": "https://mcp.example.test/mcp",
            "headers": [{"name": "Authorization", "value": "Bearer tok-123"}]
        })
    );
}

#[test]
fn bare_command_from_a_var_resolves_against_the_fake_path() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    let npx = stub(&bin, "npx");
    let (home, project) = project_with(json!({"web": {"command": "${RUNNER_CMD}"}}));
    let env = fake_env(&[&bin], &[("RUNNER_CMD", "npx")]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0])["command"],
        json!(npx.to_string_lossy())
    );
}

#[test]
fn var_defaults_and_missing_vars_never_read_the_real_environment() {
    let (home, project) = project_with(json!({
        "x": {
            "command": "/opt/x",
            "args": [
                "${MISSING:-fallback}",
                "${EMPTY:-empty-default}",
                "${SET:-unused}",
                "${MISSING}",
                "pre-${SET}-post",
                "${HOME}",
                "${ bad }",
                "${unterminated"
            ]
        }
    }));
    let env = fake_env(&[], &[("EMPTY", ""), ("SET", "yes")]);

    let servers =
        runner::harness::local_mcp_servers(home.path(), project.path(), &all_caps(), &env).unwrap();

    assert_eq!(
        server_json(&servers[0])["args"],
        json!([
            "fallback",
            "empty-default",
            "yes",
            "",
            "pre-yes-post",
            "",
            "${ bad }",
            "${unterminated"
        ])
    );
}

#[test]
fn in_a_sandbox_the_harness_runs_as_the_harness_user_without_the_machine_credential() {
    use runner::host::{HARNESS_USER, HostMode, MACHINE_CREDENTIAL_ENV};
    let found = Found {
        harness: "omp",
        program: PathBuf::from("/usr/local/bin/omp"),
        args: strings(&["--mode", "acp"]),
    };
    let cwd = Path::new("/workspace");
    let cmd = harness::spawn_command_in(HostMode::Sandbox, &found, cwd);
    assert_eq!(cmd.get_program(), "sudo");
    let args: Vec<_> = cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..6], ["-n", "-E", "-H", "-u", HARNESS_USER, "--"]);
    assert!(
        args.windows(4)
            .any(|w| w == ["claude-plan", "--", "/usr/local/bin/omp", "--mode"]),
        "{args:?}"
    );
    assert_eq!(args.last().map(String::as_str), Some("acp"));
    assert_eq!(cmd.get_current_dir(), Some(cwd));
    // Removed, not just left out: an inherited copy would otherwise pass through.
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k.to_str() == Some(MACHINE_CREDENTIAL_ENV) && v.is_none())
    );

    // What it installs goes to the kept tools folder, whose bin/ is first on its PATH (M4-012a).
    assert_eq!(
        &args[6..8],
        [
            "/usr/bin/env".to_owned(),
            format!("PATH={}", harness::HARNESS_PATH)
        ]
    );
    assert!(
        harness::HARNESS_PATH
            .split(':')
            .next()
            .is_some_and(|first| first == format!("{}/bin", harness::HARNESS_KEPT_TOOLS_DIR))
    );
    for (name, value) in harness::HARNESS_TOOLS_ENV {
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k.to_str() == Some(*name)
                    && v.and_then(|v| v.to_str()) == Some(*value)),
            "{name}"
        );
    }
    assert!(
        harness::HARNESS_TOOLS_ENV
            .iter()
            .any(|(k, v)| *k == "NPM_CONFIG_PREFIX" && *v == harness::HARNESS_KEPT_TOOLS_DIR)
    );

    // A driven harness never reads the person's own Claude sign-in (M4-008b).
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k.to_str() == Some("CLAUDE_CONFIG_DIR")
                && v.and_then(|v| v.to_str()) == Some(harness::DRIVEN_CLAUDE_CONFIG_DIR))
    );
    assert_ne!(harness::DRIVEN_CLAUDE_CONFIG_DIR, "/home/harness/.claude");

    let local = harness::spawn_command_in(HostMode::Local, &found, cwd);
    assert_eq!(local.get_program(), "/usr/local/bin/omp");
    // Nor are the person's own tools moved on their own machine.
    assert!(
        !local
            .get_envs()
            .any(|(k, _)| k.to_str() == Some("NPM_CONFIG_PREFIX"))
    );
    // On the person's own machine nothing is redirected: their logins are theirs to use there.
    assert!(
        !local
            .get_envs()
            .any(|(k, _)| k.to_str() == Some("CLAUDE_CONFIG_DIR"))
    );
}

#[test]
fn claude_code_is_a_harness_in_a_sandbox_only() {
    use runner::host::HostMode;
    let bin = TempDir::new().unwrap();
    stub(bin.path(), "claude");
    let home = TempDir::new().unwrap();
    let path = path_env(&[bin.path()]);
    // On a person's own machine `claude` is their CLI, not a harness.
    assert!(harness::discover_in(HostMode::Local, &path, home.path()).is_empty());
    let found = harness::discover_in(HostMode::Sandbox, &path, home.path());
    assert_eq!(
        summary(&found),
        vec![(harness::CLAUDE_CODE, "claude".to_owned(), strings(&[]))]
    );
    assert_eq!(
        harness::capabilities(&found, 1).harnesses,
        [harness::CLAUDE_CODE]
    );
}

#[test]
fn claude_code_runs_through_the_runner_on_the_owners_config_dir() {
    use runner::host::{HARNESS_USER, HostMode, MACHINE_CREDENTIAL_ENV};
    let found = Found {
        harness: harness::CLAUDE_CODE,
        program: PathBuf::from("/usr/local/bin/claude"),
        args: Vec::new(),
    };
    let cmd = harness::spawn_command_in(HostMode::Sandbox, &found, Path::new("/workspace"));
    assert_eq!(cmd.get_program(), "sudo");
    let args: Vec<_> = cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        &args[..6],
        strings(&["-n", "-E", "-H", "-u", HARNESS_USER, "--"])
    );
    // The harness user's PATH, with the kept tools first (M4-012a), past sudo's secure_path.
    assert_eq!(
        &args[6..8],
        [
            "/usr/bin/env".to_owned(),
            format!("PATH={}", harness::HARNESS_PATH)
        ]
    );
    // This program, as the ACP adapter for the unmodified binary.
    let sm = std::env::current_exe().unwrap();
    assert_eq!(args[8], sm.to_string_lossy());
    assert_eq!(
        &args[9..],
        strings(&["claude-acp", "--claude", "/usr/local/bin/claude"])
    );
    let env: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert!(env.contains(&(MACHINE_CREDENTIAL_ENV.to_owned(), None)));
    assert!(env.contains(&(
        "CLAUDE_CONFIG_DIR".to_owned(),
        Some(runner::claude_code::CONFIG_DIR.to_owned())
    )));
    // No API key is put in; the adapter takes the sign-in from the config dir.
    assert!(!env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"));
}

#[tokio::test]
async fn the_hello_says_which_teumi_there_is() {
    let bin = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let found = || harness::discover(&path_env(&[bin.path()]), home.path());
    assert_eq!(harness::teumi_feature(&found()).await, None);
    stub(bin.path(), "teumi");
    assert_eq!(harness::teumi_feature(&found()).await, None);
    write_file(bin.path(), "teumi", "#!/bin/sh\necho teumi 0.1.19\n", 0o755);
    assert_eq!(
        harness::teumi_feature(&found()).await.as_deref(),
        Some("teumi:0.1.19")
    );
}

#[test]
fn teumi_is_found_as_its_native_acp_mode() {
    let bin = TempDir::new().unwrap();
    stub(bin.path(), "teumi");
    stub(bin.path(), "codex-acp");
    let home = TempDir::new().unwrap();
    let found = harness::discover(&path_env(&[bin.path()]), home.path());
    assert_eq!(
        summary(&found),
        vec![
            ("codex", "codex-acp".to_owned(), strings(&[])),
            (
                "teumi",
                "teumi".to_owned(),
                strings(&[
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
                    // The live check is hub/tests/context_teumi.rs.
                    "--allow",
                    "mcp__fleet__context_search"
                ])
            ),
        ]
    );
}

/// The environment changes a sandbox spawn makes, as (name, value or removed).
fn env_changes(cmd: &Command) -> Vec<(String, Option<String>)> {
    cmd.get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect()
}

#[test]
fn teumi_hears_that_the_cloud_filters_its_network_and_nowhere_else() {
    use runner::host::HostMode;
    let teumi = Found {
        harness: "teumi",
        program: PathBuf::from("/usr/local/bin/teumi"),
        args: strings(&["acp"]),
    };
    let set = (
        harness::TEUMI_EGRESS_FILTERED_ENV.to_owned(),
        Some("1".to_owned()),
    );
    let cloud = env_changes(&harness::spawn_command_in(
        HostMode::Sandbox,
        &teumi,
        Path::new("/workspace"),
    ));
    assert!(cloud.contains(&set), "{cloud:?}");
    let own = env_changes(&harness::spawn_command_in(
        HostMode::Local,
        &teumi,
        Path::new("/tmp"),
    ));
    assert!(
        !own.iter()
            .any(|(k, _)| k == harness::TEUMI_EGRESS_FILTERED_ENV),
        "{own:?}"
    );
    let omp = Found {
        harness: "omp",
        program: PathBuf::from("/usr/local/bin/omp"),
        args: strings(&["acp"]),
    };
    let other = env_changes(&harness::spawn_command_in(
        HostMode::Sandbox,
        &omp,
        Path::new("/workspace"),
    ));
    assert!(
        !other
            .iter()
            .any(|(k, _)| k == harness::TEUMI_EGRESS_FILTERED_ENV),
        "{other:?}"
    );
}

#[test]
fn agents_signed_in_in_a_workspace_keep_their_state_in_the_harness_home_and_never_get_the_claude_token()
 {
    use runner::host::HostMode;
    let token = harness::CLAUDE_TOKEN_ENV;
    assert_eq!(token, "CLAUDE_CODE_OAUTH_TOKEN");
    for (name, program, extra) in [
        (
            "codex",
            "/usr/local/bin/codex-acp",
            vec![("CODEX_HOME", "/home/harness/.codex")],
        ),
        ("omp", "/usr/local/bin/omp", vec![]),
        (
            "teumi",
            "/usr/local/bin/teumi",
            vec![
                ("TEUMI_DEFAULT_PROVIDER", "chatgpt"),
                ("ANTHROPIC_BASE_URL", harness::TEUMI_ANTHROPIC_BASE_URL),
            ],
        ),
    ] {
        let found = Found {
            harness: name,
            program: PathBuf::from(program),
            args: Vec::new(),
        };
        let cmd = harness::spawn_command_in(HostMode::Sandbox, &found, Path::new("/workspace"));
        let env = env_changes(&cmd);
        // Removed, not just left out: an inherited copy would otherwise pass through.
        assert!(env.contains(&(token.to_owned(), None)), "{name}: {env:?}");
        assert!(
            env.contains(&(
                "CLAUDE_CONFIG_DIR".to_owned(),
                Some(harness::DRIVEN_CLAUDE_CONFIG_DIR.to_owned())
            )),
            "{name}"
        );
        for (key, value) in extra {
            assert!(
                env.contains(&(key.to_owned(), Some(value.to_owned()))),
                "{name}: {env:?}"
            );
        }
        // Nothing names the Claude Code config dir or its token file.
        assert!(
            env.iter()
                .filter_map(|(_, v)| v.as_deref())
                .all(|v| !v.starts_with("/home/harness/.claude")),
            "{name}: {env:?}"
        );
    }
    // Claude Code alone keeps the variable (it sets it itself from its token file), and on a
    // person's own machine nothing is changed.
    let claude = Found {
        harness: harness::CLAUDE_CODE,
        program: PathBuf::from("/usr/local/bin/claude"),
        args: Vec::new(),
    };
    let cmd = harness::spawn_command_in(HostMode::Sandbox, &claude, Path::new("/workspace"));
    assert!(!env_changes(&cmd).iter().any(|(k, _)| k == token));
    let local = Found {
        harness: "codex",
        program: PathBuf::from("/usr/local/bin/codex-acp"),
        args: Vec::new(),
    };
    let cmd = harness::spawn_command_in(HostMode::Local, &local, Path::new("/tmp"));
    assert!(env_changes(&cmd).is_empty());
}

#[test]
fn the_claude_adapter_in_a_workspace_runs_on_the_key_at_the_edge_and_never_on_a_sign_in() {
    use runner::host::HostMode;
    let token = harness::CLAUDE_TOKEN_ENV;
    let claude = Found {
        harness: "claude",
        program: PathBuf::from("/usr/local/bin/claude-agent-acp"),
        args: Vec::new(),
    };
    let cmd = harness::spawn_command_in(HostMode::Sandbox, &claude, Path::new("/workspace"));
    let env = env_changes(&cmd);
    // The placeholder the outbound handler swaps for the bound key, the same one the
    // `claude-code` harness uses, and nothing shaped like a real key.
    assert_eq!(
        runner::claude_code::KEY_PLACEHOLDER,
        "sm-placeholder-injected-by-outbound-handler"
    );
    assert!(
        env.contains(&(
            "ANTHROPIC_API_KEY".to_owned(),
            Some(runner::claude_code::KEY_PLACEHOLDER.to_owned())
        )),
        "{env:?}"
    );
    assert!(
        env.iter()
            .filter_map(|(_, v)| v.as_deref())
            .all(|v| !v.contains("sk-ant-")),
        "{env:?}"
    );
    for quiet in [
        "DISABLE_AUTOUPDATER",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    ] {
        assert!(
            env.contains(&(quiet.to_owned(), Some("1".to_owned()))),
            "{quiet}: {env:?}"
        );
    }
    // Never the owner's Claude plan: the token is removed and the config dir is the driven one.
    assert!(env.contains(&(token.to_owned(), None)), "{env:?}");
    assert!(env.contains(&(
        "CLAUDE_CONFIG_DIR".to_owned(),
        Some(harness::DRIVEN_CLAUDE_CONFIG_DIR.to_owned())
    )));
    // The other agents get no Anthropic key and still have the token removed.
    for (name, program) in [
        ("codex", "/usr/local/bin/codex-acp"),
        ("omp", "/usr/local/bin/omp"),
        ("teumi", "/usr/local/bin/teumi"),
    ] {
        let found = Found {
            harness: name,
            program: PathBuf::from(program),
            args: Vec::new(),
        };
        let cmd = harness::spawn_command_in(HostMode::Sandbox, &found, Path::new("/workspace"));
        let env = env_changes(&cmd);
        assert!(
            !env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"),
            "{name}: {env:?}"
        );
        assert!(env.contains(&(token.to_owned(), None)), "{name}: {env:?}");
    }
    // On a person's own machine the adapter's environment is left as it is.
    let cmd = harness::spawn_command_in(HostMode::Local, &claude, Path::new("/tmp"));
    assert!(env_changes(&cmd).is_empty());
}

/// The arguments of a sandbox spawn after `sudo`'s own, as strings.
fn spawn_args(cmd: &Command) -> Vec<String> {
    cmd.get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn edge_keys_name_providers_and_never_hold_a_key() {
    use runner::harness::EdgeKeys;
    assert_eq!(harness::EDGE_KEYS_ENV, "SM_EDGE_KEYS");
    assert!(EdgeKeys::parse("anthropic").anthropic);
    assert!(EdgeKeys::parse(" openai , anthropic ").anthropic);
    for other in [
        "",
        "openai",
        "anthropic-x",
        "Anthropic",
        "sk-ant-api03-xxxx",
    ] {
        assert!(!EdgeKeys::parse(other).anthropic, "{other}");
    }
    assert_eq!(
        EdgeKeys::default(),
        EdgeKeys {
            anthropic: false,
            test_model: false
        }
    );
}

#[test]
fn with_a_claude_api_key_at_the_edge_omp_and_teumi_run_claude_models_on_it_and_never_on_the_plan() {
    use runner::harness::EdgeKeys;
    use runner::host::HostMode;
    let key = EdgeKeys {
        anthropic: true,
        test_model: false,
    };
    let placeholder = runner::claude_code::KEY_PLACEHOLDER;
    // Not shaped like a Claude OAuth token (omp's and Teumi's Claude Code path is `sk-ant-oat`).
    assert!(!placeholder.contains("sk-ant"));
    let omp = Found {
        harness: "omp",
        program: PathBuf::from("/usr/local/bin/omp"),
        args: strings(&["acp"]),
    };
    let cmd = harness::spawn_command_with(HostMode::Sandbox, &omp, Path::new("/workspace"), key);
    let args = spawn_args(&cmd);
    let at = args
        .iter()
        .position(|a| a == "/usr/local/bin/omp")
        .expect("omp in the command");
    assert_eq!(
        args[at + 1..],
        strings(&["acp", "--model", harness::OMP_ANTHROPIC_MODEL])
    );
    assert_eq!(harness::OMP_ANTHROPIC_MODEL, "anthropic/claude-opus-5-5");
    let env = env_changes(&cmd);
    assert!(
        env.contains(&("ANTHROPIC_API_KEY".to_owned(), Some(placeholder.to_owned()))),
        "{env:?}"
    );
    let teumi = Found {
        harness: "teumi",
        program: PathBuf::from("/usr/local/bin/teumi"),
        args: strings(&["acp"]),
    };
    let cmd = harness::spawn_command_with(HostMode::Sandbox, &teumi, Path::new("/workspace"), key);
    let args = spawn_args(&cmd);
    assert_eq!(args.last().map(String::as_str), Some("acp"), "{args:?}");
    let teumi_env = env_changes(&cmd);
    assert!(teumi_env.contains(&("ANTHROPIC_API_KEY".to_owned(), Some(placeholder.to_owned()))));
    // Teumi's anthropic provider, not its chatgpt default.
    assert!(teumi_env.contains(&(
        "TEUMI_DEFAULT_PROVIDER".to_owned(),
        Some("anthropic".to_owned())
    )));
    assert!(!teumi_env.contains(&(
        "TEUMI_DEFAULT_PROVIDER".to_owned(),
        Some("chatgpt".to_owned())
    )));
    for env in [&env, &teumi_env] {
        // Never the plan: the Claude Code token and any other Anthropic credential or endpoint
        // are removed, the config dir is the driven one, and no real key is anywhere.
        for removed in [harness::CLAUDE_TOKEN_ENV]
            .into_iter()
            .chain(harness::ANTHROPIC_OVERRIDE_ENV)
        {
            if removed == "ANTHROPIC_BASE_URL" && std::ptr::eq(env, &teumi_env) {
                continue;
            }
            assert!(
                env.contains(&(removed.to_owned(), None)),
                "{removed}: {env:?}"
            );
        }
        // The only endpoint left is the runner's own: Teumi's plain-HTTP leg to the outbound
        // handler (M4-014c); omp keeps none.
        let base = env
            .iter()
            .filter(|(k, v)| k == "ANTHROPIC_BASE_URL" && v.is_some())
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>();
        if std::ptr::eq(env, &teumi_env) {
            assert_eq!(base, [Some(harness::TEUMI_ANTHROPIC_BASE_URL.to_owned())]);
        } else {
            assert!(base.is_empty(), "{env:?}");
        }
        assert!(env.contains(&(
            "CLAUDE_CONFIG_DIR".to_owned(),
            Some(harness::DRIVEN_CLAUDE_CONFIG_DIR.to_owned())
        )));
        assert!(
            env.iter()
                .filter_map(|(_, v)| v.as_deref())
                .all(|v| !v.contains("sk-ant-") && !v.starts_with("/home/harness/.claude")),
            "{env:?}"
        );
    }
    // The key changes nothing for the other agents, and Claude Code keeps its own sign-in path.
    let codex = Found {
        harness: "codex",
        program: PathBuf::from("/usr/local/bin/codex-acp"),
        args: Vec::new(),
    };
    let with = env_changes(&harness::spawn_command_with(
        HostMode::Sandbox,
        &codex,
        Path::new("/workspace"),
        key,
    ));
    let without = env_changes(&harness::spawn_command_with(
        HostMode::Sandbox,
        &codex,
        Path::new("/workspace"),
        EdgeKeys::default(),
    ));
    assert_eq!(with, without);
    let claude_code = Found {
        harness: harness::CLAUDE_CODE,
        program: PathBuf::from("/usr/local/bin/claude"),
        args: Vec::new(),
    };
    let cmd = harness::spawn_command_with(
        HostMode::Sandbox,
        &claude_code,
        Path::new("/workspace"),
        key,
    );
    assert!(
        !env_changes(&cmd)
            .iter()
            .any(|(k, _)| k == "ANTHROPIC_API_KEY"),
        "the claude-code harness sets its own auth"
    );
    // On a person's own machine the key changes nothing.
    let cmd = harness::spawn_command_with(HostMode::Local, &omp, Path::new("/tmp"), key);
    assert!(env_changes(&cmd).is_empty());
    assert_eq!(spawn_args(&cmd), strings(&["acp"]));
}

#[test]
fn without_a_key_at_the_edge_omp_and_teumi_keep_their_chatgpt_sign_in() {
    use runner::harness::EdgeKeys;
    use runner::host::HostMode;
    let none = EdgeKeys::default();
    for (name, program, provider) in [
        ("omp", "/usr/local/bin/omp", None),
        ("teumi", "/usr/local/bin/teumi", Some("chatgpt")),
    ] {
        let found = Found {
            harness: name,
            program: PathBuf::from(program),
            args: strings(&["acp"]),
        };
        let cmd =
            harness::spawn_command_with(HostMode::Sandbox, &found, Path::new("/workspace"), none);
        let args = spawn_args(&cmd);
        // Started through `sm claude-plan`, which uses the setup token when the file is there
        // and otherwise execs the harness unchanged (M4-009e).
        assert!(args.iter().any(|a| a == "claude-plan"), "{name}: {args:?}");
        assert_eq!(
            args.last().map(String::as_str),
            Some("acp"),
            "{name}: no --model until a token is there"
        );
        let env = env_changes(&cmd);
        assert!(
            !env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"),
            "{name}: {env:?}"
        );
        assert_eq!(
            env.iter()
                .find(|(k, _)| k == "TEUMI_DEFAULT_PROVIDER")
                .and_then(|(_, v)| v.as_deref()),
            provider,
            "{name}"
        );
        assert_eq!(
            harness::sandbox_env_for(name, none),
            harness::sandbox_env(name)
        );
        assert!(harness::sandbox_args(name, none).is_empty());
    }
}

#[test]
fn a_test_model_workspace_runs_teumi_on_its_test_model_with_no_sign_in_wrapper() {
    // M7-017: no `sm claude-plan` (no sign-in is read) and TEUMI_DEFAULT_PROVIDER=mock last.
    let found = Found {
        harness: "teumi",
        program: PathBuf::from("/usr/local/bin/teumi"),
        args: strings(&["acp"]),
    };
    let keys = runner::harness::EdgeKeys {
        anthropic: false,
        test_model: true,
    };
    let cmd = harness::spawn_command_with(
        runner::host::HostMode::Sandbox,
        &found,
        Path::new("/workspace"),
        keys,
    );
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(!args.iter().any(|a| a == "claude-plan"), "{args:?}");
    let provider = cmd
        .get_envs()
        .filter(|(k, _)| *k == "TEUMI_DEFAULT_PROVIDER")
        .last()
        .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
    assert_eq!(provider.as_deref(), Some("mock"));
}

#[test]
fn teumi_in_a_cloud_workspace_starts_under_the_token_limit_and_nowhere_else() {
    use runner::host::HostMode;
    let args = |harness: &'static str, mode: HostMode| -> Vec<String> {
        let found = Found {
            harness,
            program: PathBuf::from(format!("/usr/local/bin/{harness}")),
            args: strings(&["acp"]),
        };
        harness::spawn_command_in(mode, &found, Path::new("/workspace"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    };
    let cloud = args("teumi", HostMode::Sandbox);
    let at = cloud
        .iter()
        .position(|a| a == "teumi-limit")
        .unwrap_or_else(|| panic!("{cloud:?}"));
    assert_eq!(cloud[at + 1], "--");
    // Teumi itself comes after it, through `sm claude-plan` where the workspace has a sign-in.
    assert!(
        cloud[at + 2..].iter().any(|a| a == "/usr/local/bin/teumi"),
        "{cloud:?}"
    );
    for (harness, mode) in [("teumi", HostMode::Local), ("omp", HostMode::Sandbox)] {
        let other = args(harness, mode);
        assert!(
            !other.iter().any(|a| a == "teumi-limit"),
            "{harness}: {other:?}"
        );
    }
}
