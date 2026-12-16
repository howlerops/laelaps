//! pi renderer: pi.dev packages pass through untouched, the adapter is pinned, and the
//! features pi lacks (MCP without pi-mcp-adapter, subagents) are reported.

mod common;

use loadout::default_loadout;
use loadout::render::{Kind, Level, pi, render};

#[test]
fn fixture_snapshot() {
    let r = render(&common::fixture("render"), Some("pi")).unwrap();
    assert_eq!(r.kind, Kind::Pi);
    assert_eq!(r.launch.command, "npx");
    assert_eq!(
        r.launch.args,
        ["-y", &format!("pi-acp@{}", pi::ADAPTER_VERSION)]
    );
    let settings: serde_json::Value = serde_json::from_str(&r.files[".pi/settings.json"]).unwrap();
    assert_eq!(
        settings["packages"],
        serde_json::json!(["npm:context-mode"])
    );
    assert!(!r.files.contains_key(".mcp.json"));
    let unsupported = |section: &str| {
        r.reports
            .iter()
            .filter(|x| x.level == Level::Unsupported && x.section == section)
            .count()
    };
    assert_eq!(unsupported("mcp_servers"), 3);
    assert_eq!(unsupported("subagents"), 1);
    assert_eq!(
        unsupported("prompts"),
        1,
        "the review prompt clashes with the command"
    );
    assert!(r.files.contains_key(".pi/extensions/sm-loadout.ts"));
    common::snapshot("pi", &r.snapshot());
}

#[test]
fn default_loadout_has_mcp_through_the_adapter_package() {
    let r = render(&default_loadout(), Some("pi")).unwrap();
    assert!(r.files[".mcp.json"].contains("/mcp/fleet"));
    let settings: serde_json::Value = serde_json::from_str(&r.files[".pi/settings.json"]).unwrap();
    assert_eq!(
        settings["packages"],
        serde_json::json!([
            "npm:context-mode",
            "npm:pi-mcp-adapter",
            "npm:pi-rtk-optimizer"
        ])
    );
    common::snapshot("pi-default", &r.snapshot());
}
