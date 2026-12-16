//! Claude Code through the `claude-agent-acp` adapter. Project layout: `.claude/skills/`,
//! `.claude/commands/<name>.md`, `.claude/agents/<name>.md`, `.claude/settings.json`
//! (hooks, plus `harness_plugins.claude` copied untouched: `enabledPlugins`,
//! `extraKnownMarketplaces`, `statusLine`…) and `.mcp.json`.
//!
//! The model key is the placeholder [`MODEL_KEY_PLACEHOLDER`]: the workspace outbound
//! handler injects the real key, so it never enters the sandbox.

use serde_json::{Map, Value, json};

use super::{
    Kind, Launch, Level, MODEL_KEY_PLACEHOLDER, Rendered, markdown, mcp_json, positional, pretty,
};
use crate::schema::{Harness, HookEvent, Loadout};

pub const DIR: &str = ".claude";
/// npm package behind the `claude-agent-acp` registry id.
pub const ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = match (&h.command, &h.version) {
        (Some(cmd), _) => Launch {
            command: cmd.clone(),
            args: h.args.clone(),
        },
        (None, Some(v)) => Launch {
            command: "npx".into(),
            args: vec!["-y".into(), format!("{ADAPTER_PACKAGE}@{v}")],
        },
        (None, None) => Launch {
            command: "claude-agent-acp".into(),
            args: vec![],
        },
    };
    let mut r = Rendered::new(Kind::Claude, launch, l, h);
    r.env
        .entry("ANTHROPIC_API_KEY".into())
        .or_insert_with(|| MODEL_KEY_PLACEHOLDER.into());
    r.place_skills(l, &format!("{DIR}/skills"));

    for (name, c) in Loadout::present(&l.commands) {
        r.files.insert(
            format!("{DIR}/commands/{name}.md"),
            markdown(
                &[
                    ("description", c.description.as_ref().map(|d| json!(d))),
                    ("argument-hint", c.argument_hint.as_ref().map(|d| json!(d))),
                ],
                &c.prompt,
            ),
        );
    }
    for (name, p) in Loadout::present(&l.prompts) {
        let path = format!("{DIR}/commands/{name}.md");
        if r.files.contains_key(&path) {
            r.report(
                Level::Unsupported,
                "prompts",
                name,
                "a command of the same name already exists; rename one",
            );
            continue;
        }
        let (body, args) = positional(&p.template);
        let hint = (!args.is_empty()).then(|| {
            json!(
                args.iter()
                    .map(|a| format!("<{a}>"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        });
        r.files.insert(
            path,
            markdown(
                &[
                    ("description", p.description.as_ref().map(|d| json!(d))),
                    ("argument-hint", hint),
                ],
                &body,
            ),
        );
        r.report(
            Level::Adapted,
            "prompts",
            name,
            "Claude Code has no saved prompts; rendered as a slash command with positional arguments",
        );
    }
    for (name, a) in Loadout::present(&l.subagents) {
        r.files.insert(
            format!("{DIR}/agents/{name}.md"),
            markdown(
                &[
                    ("name", Some(json!(name))),
                    ("description", Some(json!(a.description))),
                    (
                        "tools",
                        (!a.tools.is_empty()).then(|| json!(a.tools.join(", "))),
                    ),
                    ("model", a.model_hint.as_ref().map(|m| json!(m))),
                ],
                &a.prompt,
            ),
        );
    }
    if let Some(m) = mcp_json(l) {
        r.files.insert(".mcp.json".into(), m);
    }

    let mut settings = match l.harness_plugins.get("claude") {
        Some(Some(Value::Object(m))) => m.clone(),
        Some(Some(_)) => {
            r.report(
                Level::Unsupported,
                "harness_plugins",
                "claude",
                "expected an object of .claude/settings.json keys",
            );
            Map::new()
        }
        _ => Map::new(),
    };
    let hooks = hooks(l);
    if !hooks.is_empty() {
        let slot = settings
            .entry("hooks")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(existing) = slot {
            for (event, groups) in hooks {
                let Value::Array(mut groups) = groups else {
                    continue;
                };
                match existing.get_mut(&event) {
                    Some(Value::Array(list)) => list.append(&mut groups),
                    _ => {
                        existing.insert(event, Value::Array(groups));
                    }
                }
            }
        }
    }
    if !settings.is_empty() {
        r.files.insert(
            format!("{DIR}/settings.json"),
            pretty(&Value::Object(settings)),
        );
    }
    r
}

/// Loadout hooks as Claude Code `settings.json` hook groups, keyed by event.
pub(crate) fn hooks(l: &Loadout) -> Map<String, Value> {
    let mut out: Map<String, Value> = Map::new();
    for (_, h) in Loadout::present(&l.hooks) {
        let event = match h.event {
            HookEvent::SessionStart => "SessionStart",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::Stop => "Stop",
            HookEvent::SubagentStop => "SubagentStop",
        };
        let mut command = json!({"type": "command", "command": h.command});
        if let Some(t) = h.timeout_secs {
            command["timeout"] = json!(t);
        }
        let mut group = json!({"hooks": [command]});
        if let Some(m) = &h.matcher {
            group["matcher"] = json!(m);
        }
        match out.get_mut(event) {
            Some(Value::Array(list)) => list.push(group),
            _ => {
                out.insert(event.into(), json!([group]));
            }
        }
    }
    out
}
