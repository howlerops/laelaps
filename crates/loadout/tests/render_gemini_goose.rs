//! Gemini CLI and Goose renderers.

mod common;

use loadout::default_loadout;
use loadout::render::{Kind, Level, render};
use serde_json::{Value, json};

fn has(r: &loadout::render::Rendered, level: Level, section: &str, name: &str) -> bool {
    r.reports
        .iter()
        .any(|x| x.level == level && x.section == section && x.name == name)
}

#[test]
fn gemini_fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("gemini")).unwrap();
    assert_eq!(r.kind, Kind::Gemini);
    assert_eq!(r.launch.command, "npx");
    assert_eq!(r.launch.args, ["-y", "@google/gemini-cli@0.74.0", "--acp"]);
    let s: Value = serde_json::from_str(&r.files[".gemini/settings.json"]).unwrap();
    assert_eq!(s["general"]["vimMode"], true);
    assert_eq!(
        s["mcpServers"]["fleet"],
        json!({"httpUrl": "${SM_HUB_URL}/mcp/fleet"})
    );
    assert_eq!(
        s["mcpServers"]["db"]["url"],
        "https://db.internal.example.com/sse"
    );
    assert_eq!(s["mcpServers"]["docs"]["args"], json!(["--readonly"]));
    // The passthrough's own hook stays first; the Loadout's follows it.
    assert_eq!(s["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
    assert_eq!(s["hooks"]["AfterTool"][0]["matcher"], "replace|write_file");
    assert_eq!(s["hooks"]["AfterTool"][0]["hooks"][0]["timeout"], 60000);
    assert_eq!(s["hooks"]["BeforeTool"][0]["matcher"], "run_shell_command");
    let review: toml::Table = toml::from_str(&r.files[".gemini/commands/review.toml"]).unwrap();
    assert_eq!(
        review["prompt"].as_str(),
        Some("Review the changes since {{args}}.")
    );
    let bug: toml::Table = toml::from_str(&r.files[".gemini/commands/bug.toml"]).unwrap();
    assert_eq!(
        bug["prompt"].as_str(),
        Some("Fix <issue> in <area>, then add a test for <issue>.")
    );
    let agent = &r.files[".gemini/agents/reviewer.md"];
    assert!(agent.contains("- read_file") && agent.contains("- grep_search"));
    assert!(has(&r, Level::Unsupported, "hooks", "child"));
    assert!(has(&r, Level::Unsupported, "prompts", "review"));
    assert!(has(&r, Level::Adapted, "subagents", "reviewer"));
    common::snapshot("gemini", &r.snapshot());
}

#[test]
fn goose_fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("goose")).unwrap();
    assert_eq!(r.kind, Kind::Goose);
    assert_eq!(r.launch.command, "goose");
    assert_eq!(r.launch.args, ["acp"]);
    assert_eq!(r.env["GOOSE_MODEL"], "gpt-5");
    assert!(r.files.contains_key(".agents/skills/review/SKILL.md"));
    assert!(r.session_mcp.iter().all(|s| s["name"] != "db"));
    assert_eq!(r.session_mcp.len(), 2);
    assert!(has(&r, Level::Unsupported, "mcp_servers", "db"));
    assert!(has(&r, Level::Unsupported, "subagents", "reviewer"));
    assert!(has(&r, Level::Unsupported, "hooks", "fmt"));
    assert!(has(&r, Level::Unsupported, "harness_plugins", "goose"));
    common::snapshot("goose", &r.snapshot());
}

#[test]
fn default_loadout_has_nothing_unsupported() {
    for harness in ["gemini", "goose"] {
        let r = render(&default_loadout(), Some(harness)).unwrap();
        assert!(r.reports.is_empty(), "{harness}: {:?}", r.reports);
        assert!(r.session_mcp.iter().any(|s| s["name"] == "fleet"));
        common::snapshot(&format!("{harness}-default"), &r.snapshot());
    }
}
