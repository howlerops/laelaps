//! opencode (`opencode acp`). Project layout read from the opencode 1.19.6 binary:
//! `opencode.json` at the project root (`mcp`, plus `harness_plugins.opencode`), and
//! under `.opencode/`: `skills/<name>/SKILL.md`, `commands/<name>.md` (templates with
//! `$ARGUMENTS`, `$1`…), `agents/<name>.md` and `plugins/*.ts` for hooks.
//!
//! opencode has no saved prompts apart from commands, so prompts become commands.
//! A remote MCP server is tried as streamable HTTP first and SSE second.

use serde_json::{Map, Value, json};

use super::{Kind, Launch, Level, Rendered, markdown, positional, pretty, sorted};
use crate::schema::{Harness, HookEvent, Loadout, McpServer};

pub const DIR: &str = ".opencode";
pub const CONFIG: &str = "opencode.json";
pub const SCHEMA: &str = "https://opencode.ai/config.json";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = Launch {
        command: h.command.clone().unwrap_or_else(|| "opencode".into()),
        args: if h.command.is_some() {
            h.args.clone()
        } else {
            vec!["acp".into()]
        },
    };
    let mut r = Rendered::new(Kind::Opencode, launch, l, h);
    if h.registry.is_some() {
        r.report(
            Level::Adapted,
            "harness",
            "opencode",
            "opencode speaks ACP itself; launched as `opencode acp` from PATH",
        );
    }
    r.place_skills(l, &format!("{DIR}/skills"));

    for (name, c) in Loadout::present(&l.commands) {
        r.files.insert(
            format!("{DIR}/commands/{name}.md"),
            markdown(
                &[("description", c.description.as_ref().map(|d| json!(d)))],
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
        let (body, _) = positional(&p.template);
        r.files.insert(
            path,
            markdown(
                &[("description", p.description.as_ref().map(|d| json!(d)))],
                &body,
            ),
        );
        r.report(
            Level::Adapted,
            "prompts",
            name,
            "opencode has no saved prompts; rendered as a command with $1, $2… placeholders",
        );
    }

    for (name, a) in Loadout::present(&l.subagents) {
        let tools = (!a.tools.is_empty()).then(|| {
            // opencode turns tools off by name; an allow list becomes "all off, these on".
            let mut m = Map::from_iter([("*".to_owned(), json!(false))]);
            for t in &a.tools {
                m.insert(t.to_lowercase(), json!(true));
            }
            Value::Object(m)
        });
        r.files.insert(
            format!("{DIR}/agents/{name}.md"),
            markdown(
                &[
                    ("description", Some(json!(a.description))),
                    ("mode", Some(json!("subagent"))),
                    ("tools", tools.map(|t| sorted(&t))),
                ],
                &a.prompt,
            ),
        );
        if a.model_hint.is_some() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "opencode wants a provider/model id, not a hint; left out",
            );
        }
        if !a.tools.is_empty() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "tool names lower-cased for opencode's tool switches",
            );
        }
    }

    let mut config = match l.harness_plugins.get("opencode") {
        Some(Some(Value::Object(m))) => m.clone(),
        Some(Some(_)) => {
            r.report(
                Level::Unsupported,
                "harness_plugins",
                "opencode",
                "expected an object of opencode.json keys",
            );
            Map::new()
        }
        _ => Map::new(),
    };
    let mut mcp = Map::new();
    for (name, s) in Loadout::present(&l.mcp_servers) {
        let v = match s {
            McpServer::Stdio { command, args, env } => {
                let mut cmd = vec![command.clone()];
                cmd.extend(args.iter().cloned());
                let mut v = json!({"type": "local", "command": cmd});
                if !env.is_empty() {
                    v["environment"] = json!(env);
                }
                v
            }
            McpServer::Http { url, headers } | McpServer::Sse { url, headers } => {
                if matches!(s, McpServer::Sse { .. }) {
                    r.report(
                        Level::Adapted,
                        "mcp_servers",
                        name,
                        "opencode has one remote type; it tries streamable HTTP, then SSE",
                    );
                }
                let mut v = json!({"type": "remote", "url": url});
                if !headers.is_empty() {
                    v["headers"] = json!(headers);
                }
                v
            }
        };
        mcp.insert(name.clone(), v);
    }
    if !mcp.is_empty() {
        let slot = config
            .entry("mcp")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(m) = slot {
            m.extend(mcp);
        }
    }
    if let Some(module) = plugin_module(l, &mut r) {
        r.files
            .insert(format!("{DIR}/plugins/sm-loadout.ts"), module);
    }
    if !config.is_empty() {
        config.entry("$schema").or_insert_with(|| json!(SCHEMA));
        r.files
            .insert(CONFIG.into(), pretty(&Value::Object(config)));
    }
    r
}

/// Loadout hooks as one opencode plugin. pre_tool_use runs in `tool.execute.before`,
/// where throwing stops the call; session_start and stop ride the `session.created`
/// and `session.idle` events; user_prompt_submit runs on `chat.message`.
fn plugin_module(l: &Loadout, r: &mut Rendered) -> Option<String> {
    let mut entries = Vec::new();
    for (name, h) in Loadout::present(&l.hooks) {
        let event = match h.event {
            HookEvent::SessionStart => "session.created",
            HookEvent::UserPromptSubmit => "chat.message",
            HookEvent::PreToolUse => "tool.execute.before",
            HookEvent::PostToolUse => "tool.execute.after",
            HookEvent::Stop => "session.idle",
            HookEvent::SubagentStop => {
                r.report(
                    Level::Unsupported,
                    "hooks",
                    name,
                    "opencode has no subagent-stop event; run it on stop instead",
                );
                continue;
            }
        };
        if h.matcher.is_some() && !matches!(h.event, HookEvent::PreToolUse | HookEvent::PostToolUse)
        {
            r.report(
                Level::Adapted,
                "hooks",
                name,
                "matcher ignored: it only applies to tool events",
            );
        }
        entries.push(json!({
            "name": name,
            "event": event,
            "matcher": h.matcher,
            "command": h.command,
            "timeoutMs": u64::from(h.timeout_secs.unwrap_or(60)) * 1000,
        }));
    }
    if entries.is_empty() {
        return None;
    }
    let hooks = serde_json::to_string_pretty(&sorted(&Value::Array(entries))).expect("json");
    Some(format!(
        r#"// Generated by sprite-machine from the Loadout's hooks. Do not edit: changes are
// overwritten on the next render.
import {{ spawnSync }} from "node:child_process";

const HOOKS = {hooks};

type Hook = (typeof HOOKS)[number];

function run(hook: Hook, payload: unknown, cwd: string) {{
	return spawnSync(hook.command, {{
		shell: true,
		cwd,
		input: JSON.stringify(payload),
		timeout: hook.timeoutMs,
		encoding: "utf8",
	}});
}}

// Tool names differ by harness ("Edit" in Claude Code, "edit" here), so matchers
// compare without case.
function matches(hook: Hook, tool: string | undefined) {{
	if (!hook.matcher || !tool) return true;
	return new RegExp(`^(?:${{hook.matcher}})$`, "i").test(tool);
}}

const on = (event: string) => HOOKS.filter((h) => h.event === event);

export const SmLoadout = async ({{ directory }}: {{ directory: string }}) => ({{
	"tool.execute.before": async (input: any, output: any) => {{
		for (const hook of on("tool.execute.before")) {{
			if (!matches(hook, input?.tool)) continue;
			const res = run(hook, {{ ...input, args: output?.args }}, directory);
			if (res.status !== 0) {{
				throw new Error((res.stderr || res.stdout || `hook ${{hook.name}} failed`).trim());
			}}
		}}
	}},
	"tool.execute.after": async (input: any, output: any) => {{
		for (const hook of on("tool.execute.after")) {{
			if (matches(hook, input?.tool)) run(hook, {{ ...input, output: output?.output }}, directory);
		}}
	}},
	"chat.message": async (input: any) => {{
		for (const hook of on("chat.message")) run(hook, input, directory);
	}},
	event: async ({{ event }}: {{ event: any }}) => {{
		for (const hook of on(event?.type)) run(hook, event, directory);
	}},
}});
"#
    ))
}
