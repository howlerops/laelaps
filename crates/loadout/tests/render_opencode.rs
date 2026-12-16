//! opencode renderer: opencode.json for MCP and passthrough keys, `.opencode/` for
//! skills, commands (prompts too), agents and the hooks plugin.

mod common;

use loadout::default_loadout;
use loadout::render::{Kind, Level, render};
use serde_json::{Value, json};

#[test]
fn fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("opencode")).unwrap();
    assert_eq!(r.kind, Kind::Opencode);
    assert_eq!(r.launch.command, "opencode");
    assert_eq!(r.launch.args, ["acp"]);
    let c: Value = serde_json::from_str(&r.files["opencode.json"]).unwrap();
    assert_eq!(c["theme"], "tokyonight");
    assert_eq!(c["plugin"], json!(["opencode-wakatime"]));
    assert_eq!(c["$schema"], "https://opencode.ai/config.json");
    assert_eq!(
        c["mcp"]["docs"],
        json!({"type": "local", "command": ["docs-mcp", "--readonly"], "environment": {"DOCS_ROOT": "/docs"}})
    );
    assert_eq!(c["mcp"]["db"]["type"], "remote");
    assert!(r.files[".opencode/commands/bug.md"].contains("Fix $1 in $2"));
    let agent = &r.files[".opencode/agents/reviewer.md"];
    assert!(agent.contains("mode: subagent"));
    assert!(agent.contains("grep: true"));
    assert!(r.files.contains_key(".opencode/plugins/sm-loadout.ts"));
    let has = |level, section: &str, name: &str| {
        r.reports
            .iter()
            .any(|x| x.level == level && x.section == section && x.name == name)
    };
    assert!(has(Level::Adapted, "mcp_servers", "db"));
    assert!(has(Level::Unsupported, "prompts", "review"));
    assert!(has(Level::Unsupported, "hooks", "child"));
    common::snapshot("opencode", &r.snapshot());
}

#[test]
fn default_loadout_reaches_the_fleet() {
    let r = render(&default_loadout(), Some("opencode")).unwrap();
    let c: Value = serde_json::from_str(&r.files["opencode.json"]).unwrap();
    assert_eq!(c["mcp"]["fleet"]["url"], "${SM_HUB_URL}/mcp/fleet");
    assert!(r.reports.is_empty(), "{:?}", r.reports);
    common::snapshot("opencode-default", &r.snapshot());
}
