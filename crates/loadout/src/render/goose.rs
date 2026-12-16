//! Goose (`goose acp`). Goose keeps extensions, providers and slash commands in the
//! user's own config, so a project carries little: skills in `.agents/skills/<name>/`
//! (Goose's recommended path) and MCP servers through ACP `session/new`, which Goose
//! turns into session extensions. Goose filters out SSE servers there.
//!
//! Goose has no project commands, saved prompts, subagents or hooks; commands and
//! prompts become skills and the rest is reported. `harness_plugins.goose` may hold
//! `GOOSE_*` settings (for example `GOOSE_MODEL`), which go into the session env.

use serde_json::Value;

use super::codex::as_skills;
use super::{Kind, Launch, Level, Rendered};
use crate::schema::{Harness, Loadout, McpServer};

pub const SKILLS: &str = ".agents/skills";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = Launch {
        command: h.command.clone().unwrap_or_else(|| "goose".into()),
        args: if h.command.is_some() && !h.args.is_empty() {
            h.args.clone()
        } else {
            vec!["acp".into()]
        },
    };
    let mut r = Rendered::new(Kind::Goose, launch, l, h);
    r.place_skills(l, SKILLS);
    as_skills(
        l,
        &mut r,
        SKILLS,
        "Goose has no project slash commands; rendered as a skill (no $ARGUMENTS)",
        "Goose has no saved prompts; rendered as a skill",
    );

    for (name, s) in Loadout::present(&l.mcp_servers) {
        if matches!(s, McpServer::Sse { .. }) {
            r.report(
                Level::Unsupported,
                "mcp_servers",
                name,
                "Goose drops SSE servers from session/new; serve it over streamable HTTP",
            );
        }
    }
    r.session_mcp
        .retain(|s| s.get("type").and_then(Value::as_str) != Some("sse"));

    for (name, _) in Loadout::present(&l.subagents) {
        r.report(
            Level::Unsupported,
            "subagents",
            name,
            "Goose has no project subagents; use a recipe in the user's Goose config",
        );
    }
    for (name, _) in Loadout::present(&l.hooks) {
        r.report(
            Level::Unsupported,
            "hooks",
            name,
            "Goose has no tool or session hooks",
        );
    }

    match l.harness_plugins.get("goose") {
        Some(Some(Value::Object(m))) => {
            for (k, v) in m {
                match v {
                    Value::String(s) if k.starts_with("GOOSE_") => {
                        r.env.insert(k.clone(), s.clone());
                    }
                    _ => r.report(
                        Level::Unsupported,
                        "harness_plugins",
                        "goose",
                        &format!("{k}: only GOOSE_* string settings can be carried, as env"),
                    ),
                }
            }
        }
        Some(Some(_)) => r.report(
            Level::Unsupported,
            "harness_plugins",
            "goose",
            "expected an object of GOOSE_* settings",
        ),
        _ => {}
    }
    r
}
