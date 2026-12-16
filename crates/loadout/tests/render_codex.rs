//! Codex renderer: one `.codex/config.toml` (MCP, hooks, roles, passthrough keys),
//! commands and prompts as skills, and SSE reported as unsupported.

mod common;

use loadout::default_loadout;
use loadout::render::{Kind, Level, codex, render};

fn config(r: &loadout::render::Rendered) -> toml::Table {
    toml::from_str(&r.files[".codex/config.toml"]).unwrap()
}

#[test]
fn fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("codex")).unwrap();
    assert_eq!(r.kind, Kind::Codex);
    assert_eq!(r.launch.command, "npx");
    assert_eq!(
        r.launch.args,
        ["-y", &format!("{}@0.16.0", codex::ADAPTER_PACKAGE)]
    );
    let c = config(&r);
    assert_eq!(c["model"].as_str(), Some("gpt-5-codex"));
    let servers = c["mcp_servers"].as_table().unwrap();
    let mut names: Vec<_> = servers.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(
        names,
        ["docs", "extra", "fleet"],
        "passthrough kept, SSE dropped"
    );
    assert_eq!(servers["docs"]["args"][0].as_str(), Some("--readonly"));
    assert_eq!(c["features"]["hooks"].as_bool(), Some(true));
    assert!(c["hooks"]["PreToolUse"].is_array());
    assert_eq!(
        c["agents"]["reviewer"]["config_file"].as_str(),
        Some("agents/reviewer.toml")
    );
    let role: toml::Table = toml::from_str(&r.files[".codex/agents/reviewer.toml"]).unwrap();
    assert_eq!(
        role["developer_instructions"].as_str(),
        Some("You review code.")
    );
    assert!(r.files.contains_key(".agents/skills/review/SKILL.md"));
    assert!(r.files[".agents/skills/bug/SKILL.md"].contains("Fix $1 in $2"));
    let has = |level, section: &str, name: &str| {
        r.reports
            .iter()
            .any(|x| x.level == level && x.section == section && x.name == name)
    };
    assert!(has(Level::Unsupported, "mcp_servers", "db"));
    assert!(has(Level::Unsupported, "prompts", "review"));
    assert!(has(Level::Adapted, "subagents", "reviewer"));
    assert_eq!(
        r.env["OPENAI_API_KEY"],
        loadout::render::MODEL_KEY_PLACEHOLDER
    );
    common::snapshot("codex", &r.snapshot());
}

#[test]
fn default_loadout_reaches_the_fleet() {
    let r = render(&default_loadout(), Some("codex")).unwrap();
    let c = config(&r);
    assert_eq!(
        c["mcp_servers"]["fleet"]["url"].as_str(),
        Some("${SM_HUB_URL}/mcp/fleet")
    );
    assert!(r.reports.iter().all(|x| x.level != Level::Unsupported));
    common::snapshot("codex-default", &r.snapshot());
}
