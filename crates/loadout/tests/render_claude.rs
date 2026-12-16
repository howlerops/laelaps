//! Claude Code renderer: the rendered tree (skills, commands, agents, hooks, MCP,
//! plugins passthrough) with the model key as a placeholder, and the v1 manifest
//! reproduced by the default Loadout.

mod common;

use loadout::default_loadout;
use loadout::render::{Kind, MODEL_KEY_PLACEHOLDER, render};
use serde_json::Value;

#[test]
fn fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("claude")).unwrap();
    assert_eq!(r.kind, Kind::Claude);
    assert_eq!(
        r.launch.args[1],
        "@agentclientprotocol/claude-agent-acp@0.99.0"
    );
    assert_eq!(r.env["ANTHROPIC_API_KEY"], MODEL_KEY_PLACEHOLDER);
    let settings: Value = serde_json::from_str(&r.files[".claude/settings.json"]).unwrap();
    assert_eq!(settings["enabledPlugins"]["oh-my-claudecode@omc"], true);
    assert_eq!(settings["hooks"]["PostToolUse"][0]["matcher"], "Edit|Write");
    assert_eq!(
        settings["hooks"]["SubagentStop"][0]["hooks"][0]["command"],
        "echo child done"
    );
    assert!(r.files[".claude/agents/reviewer.md"].contains("tools: Read, Grep"));
    assert!(r.files.contains_key(".mcp.json"));
    common::snapshot("claude", &r.snapshot());
}

/// The default Loadout gives Claude Code the same settings v1 installed
/// (manifest/claude-settings/settings.json on branch v1-final), less the
/// dangerous-mode prompt skip, plus the fleet MCP server.
#[test]
fn default_loadout_reproduces_v1_settings() {
    let r = render(&default_loadout(), Some("claude")).unwrap();
    let s: Value = serde_json::from_str(&r.files[".claude/settings.json"]).unwrap();
    let plugins = s["enabledPlugins"].as_object().unwrap();
    assert_eq!(plugins.len(), 30);
    assert!(plugins.values().all(|v| v == true));
    for m in ["claude-code-plugins", "claude-code-workflows", "omc"] {
        assert_eq!(s["extraKnownMarketplaces"][m]["source"]["source"], "git");
    }
    assert_eq!(s["env"]["CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS"], "1");
    assert_eq!(s["statusLine"]["type"], "command");
    assert!(s.get("skipDangerousModePermissionPrompt").is_none());
    let mcp: Value = serde_json::from_str(&r.files[".mcp.json"]).unwrap();
    assert_eq!(mcp["mcpServers"]["fleet"]["type"], "http");
    assert_eq!(r.env["ANTHROPIC_API_KEY"], MODEL_KEY_PLACEHOLDER);
    common::snapshot("claude-default", &r.snapshot());
}
